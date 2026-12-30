//! Issue 1527: a session whose invocation says `reportAfter` ends its turn before the clean-checkout test report runs. `turn-complete` says
//! `reportFollows` once the bundle and the summary are stored, the heartbeats go on while the report runs, and `report-complete` carries the
//! record of the report. Every other session keeps the order it had. The whole agent runs in process against the fake AWS and the fake ACP engine; the
//! report's command waits for a file, never for a time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{REPORT_CLOCK, ReportClock, ReportHook, Settings};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{
    DirectOutcome, DirectSlice, TestReport, TestReportStatus, s3 as keys,
};
use harness_protocol::envelope::EventType;
use harness_protocol::output_pins::sha256_hex;
use harness_protocol::runtime::InvocationResponse;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PASS: &str = "echo \"3 passed in 0.01s\"";
const WAIT: Duration = Duration::from_secs(60);

fn settings() -> Settings {
    Settings {
        enabled: true,
        budget: Duration::ZERO,
        step: Duration::from_secs(50),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }
}

fn slice(last: bool) -> DirectSlice {
    DirectSlice {
        last,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: !last,
    }
}

async fn rig(command: &str, after: bool) -> Direct {
    Direct::start(Opts {
        scenario: "report_green",
        timeout_s: 3600,
        test_command: Some(command.to_string()),
        report_after: after,
        ..Opts::default()
    })
    .await
}

async fn run(d: &Direct) -> InvocationResponse {
    let report = Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>;
    let deps = Deps {
        hooks: Some(Hooks::new(vec![report])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

fn key() -> String {
    keys::test_report_key_t(RUN, 1)
}

fn report_of(d: &Direct) -> TestReport {
    serde_json::from_slice(&d.aws.get(&key()).unwrap()).unwrap()
}

/// A test command that says it began in `<gate>.began` and ends once `<gate>` is there.
fn gated(gate: &Path) -> String {
    let g = gate.display();
    format!("touch {g}.began; while [ ! -e {g} ]; do sleep 0.05; done; {PASS}")
}

fn gate(label: &str) -> PathBuf {
    common::scratch(label).join("go")
}

async fn until(what: &str, ready: impl Fn() -> bool) {
    let end = tokio::time::Instant::now() + WAIT;
    while !ready() {
        assert!(tokio::time::Instant::now() < end, "waited for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The run, and what `during` does while its report's command waits; the command ends after it.
async fn with_gate<F: Future<Output = ()>>(
    d: &Direct,
    gate: &Path,
    during: F,
) -> InvocationResponse {
    let began = PathBuf::from(format!("{}.began", gate.display()));
    let meanwhile = async {
        until("the report's command", || began.exists()).await;
        during.await;
        std::fs::write(gate, "").unwrap();
    };
    tokio::join!(run(d), meanwhile).0
}

/// The turn ended before the report: one turn-complete that says so, and one report-complete.
fn follows(d: &Direct) -> TurnCompleteRequest {
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1, "{complete:?}");
    assert!(complete[0].report_follows, "{complete:?}");
    assert_eq!(d.aws.report_complete().len(), 1);
    complete[0].clone()
}

/// The order every session had: the report first, no word that one follows.
fn earlier_order(d: &Direct, why: &str) -> TurnCompleteRequest {
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1, "{why}: {complete:?}");
    assert!(!complete[0].report_follows, "{why}");
    assert!(d.aws.report_complete().is_empty(), "{why}");
    complete[0].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_the_turn_ends_while_the_report_runs_and_the_report_is_told_after() {
    let g = gate("i1527-order");
    let d = rig(&gated(&g), true).await;
    let resp = with_gate(&d, &g, async {
        until("turn-complete", || !d.aws.complete().is_empty()).await;
        let c = &d.aws.complete()[0];
        let pins = c.output_pins.clone().unwrap();
        assert!(pins.bundle.is_some() && pins.summary.is_some());
        assert_eq!((c.report_follows, pins.test_report), (true, None));
        assert_eq!(
            d.events_of(EventType::TurnEnded).len(),
            1,
            "the last word of the turn is there first"
        );
        assert!(d.aws.get(&key()).is_none() && d.aws.report_complete().is_empty());
        // The state that waits for the report lives on these.
        let beats = d.aws.heartbeats().len();
        until("two more heartbeats", || {
            d.aws.heartbeats().len() >= beats + 2
        })
        .await;
    })
    .await;
    let c = follows(&d);
    let told = &d.aws.report_complete()[0];
    assert_eq!(
        (told.run_id.as_str(), told.agent_id.as_str(), told.turn),
        (RUN, "direct", 1)
    );
    let stored = d.aws.versions_of(&key());
    let pin = told.report.clone().unwrap();
    assert_eq!(pin.sha256, sha256_hex(&stored[0].1));
    assert_eq!(pin.version_id.as_ref(), Some(&stored[0].0));
    assert_eq!(
        (stored.len(), report_of(&d).status),
        (1, TestReportStatus::Ran)
    );
    assert_eq!(resp.last_commit_sha, Some(report_of(&d).head_sha));
    assert_eq!(c.last_commit_sha, resp.last_commit_sha);
    let keyed = d.aws.completion_keys();
    let of = |path: &str| keyed.iter().find(|(p, _)| p == path).unwrap().1.clone();
    assert!(of("/internal/report-complete").is_some());
    assert_eq!(
        of("/internal/report-complete"),
        of("/internal/turn-complete")
    );
}

/// The same run in both orders: the same label, the same turn but for the two members, the same report and the same events.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_both_orders_say_the_same_of_the_run() {
    let (off, on) = (rig(PASS, false).await, rig(PASS, true).await);
    let (a, b) = (run(&off).await, run(&on).await);
    assert_eq!(
        (a.outcome, a.stop_reason, a.error),
        (b.outcome, b.stop_reason, b.error)
    );
    let (x, y) = (earlier_order(&off, "off"), follows(&on));
    let pinned = |c: &TurnCompleteRequest| c.output_pins.clone().unwrap().test_report.is_some();
    assert_eq!((pinned(&x), pinned(&y)), (true, false));
    let same = |c: &TurnCompleteRequest| {
        let mut v = serde_json::to_value(c).unwrap();
        for k in [
            "outputPins",
            "reportFollows",
            "lastCommitSha",
            "durationMs",
            "maxSilentGapS",
        ] {
            v.as_object_mut().unwrap().remove(k);
        }
        v
    };
    assert_eq!(same(&x), same(&y));
    assert_eq!(off.summary().outcome, on.summary().outcome);
    let steps = |d: &Direct| {
        report_of(d)
            .steps
            .iter()
            .map(|s| (s.command.clone(), s.exit_code, s.counts))
            .collect::<Vec<_>>()
    };
    assert_eq!(steps(&off), steps(&on));
    // The events as they came: the report's words follow the end of the turn, and nothing else moves.
    let came = |d: &Direct| {
        d.aws
            .events()
            .iter()
            .map(|(e, v)| format!("{e:?} {} {}", v["kind"], v["state"]))
            .collect::<Vec<_>>()
    };
    let (first, mut after) = (came(&off), came(&on));
    let end = after.iter().position(|e| e.starts_with("TurnEnded"));
    let after_end = &mut after[end.unwrap()..];
    assert!(after_end.len() > 1, "the report's words come last");
    after_end.rotate_left(1);
    assert_eq!(first, after);
    let ended = |d: &Direct| d.events_of(EventType::TurnEnded)[0]["label"].clone();
    assert_eq!(ended(&off), ended(&on));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_foreign_object_at_the_reports_key_still_ends_the_run_as_a_conflict() {
    let d = rig(PASS, true).await;
    d.aws.put(&key(), b"{}".to_vec());
    run(&d).await;
    earlier_order(&d, "a foreign object");
    let ended = d.events_of(EventType::TurnEnded)[0]["directOutcome"].clone();
    assert_eq!(ended, DirectOutcome::StoppedOther.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_foreign_object_that_comes_later_drops_the_report_and_not_the_label() {
    let g = gate("i1527-late");
    let d = rig(&gated(&g), true).await;
    with_gate(&d, &g, async {
        until("turn-complete", || !d.aws.complete().is_empty()).await;
        d.aws.put(&key(), b"{}".to_vec());
    })
    .await;
    follows(&d);
    assert_eq!(d.aws.report_complete()[0].report, None);
    let ended = d.events_of(EventType::TurnEnded);
    assert_eq!(
        (ended.len(), &ended[0]["directOutcome"]),
        (1, &DirectOutcome::ReportedDone.as_str().into())
    );
}

/// What keeps the earlier order although the invocation says `reportAfter`.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_turn_that_cannot_be_delivered_first_keeps_the_earlier_order() {
    let d = rig(PASS, true).await;
    d.aws.refuse_lists();
    run(&d).await;
    assert!(
        earlier_order(&d, "the key cannot be listed")
            .output_pins
            .unwrap()
            .test_report
            .is_some()
    );

    let d = rig(PASS, true).await;
    d.aws.fail_puts("summary.json", 50);
    run(&d).await;
    earlier_order(&d, "no summary is stored");

    let d = rig(PASS, true).await;
    d.aws.fail_puts("/bundle", 50);
    run(&d).await;
    earlier_order(&d, "no bundle is stored");

    let mut d = rig(PASS, true).await;
    d.req.timeout_s = 200;
    run(&d).await;
    earlier_order(&d, "no time to begin a report");

    let mut d = rig(PASS, true).await;
    d.req.timeout_s = 200;
    d.req.slice = Some(slice(false));
    run(&d).await;
    assert_eq!(earlier_order(&d, "owed").report_owed, Some(true));

    let d = rig(PASS, true).await;
    let deps = Deps {
        hooks: Some(Hooks::new(vec![])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    earlier_order(&d, "the stage makes no reports");
}

/// A report session's turn is its report: nothing of it can follow.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_report_session_keeps_the_earlier_order() {
    let first = rig(PASS, false).await;
    run(&first).await;
    let git = first.summary().git;
    let mut d = rig(PASS, true).await;
    d.aws.put(
        &keys::bundle_key_t(RUN, 1),
        first.aws.get(&keys::bundle_key(RUN)).unwrap(),
    );
    d.req.turn = 2;
    d.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d.req.repo = harness_protocol::runtime::RepoSource::S3Bundle {
        uri: keys::uri(direct_support::BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d.req.slice = Some(DirectSlice {
        base_sha: git.base_sha,
        restore_head: git.head_sha,
        sessions_before: Some(1),
        report_only: true,
        ..slice(true)
    });
    run(&d).await;
    let c = earlier_order(&d, "a report session");
    assert!(c.output_pins.unwrap().test_report.is_some());
}

/// The time of the session ends the report: the commands without a result are said, and no report session is asked for a delivered run.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_report_that_is_cut_is_not_owed() {
    let dir = common::scratch("i1527-cut");
    std::fs::create_dir_all(&dir).unwrap();
    let cut = |after: bool| {
        let first = dir.join(after.to_string());
        async move {
            let two = format!(
                "touch {}; {PASS}\necho \"4 passed in 0.01s\"",
                first.display()
            );
            let mut d = rig(&two, after).await;
            d.req.slice = Some(slice(false));
            // The time is out once the first command ran.
            let clock: ReportClock = Arc::new(move |started| {
                let out = Duration::from_secs(3600);
                if first.exists() {
                    out
                } else {
                    started.elapsed()
                }
            });
            REPORT_CLOCK.scope(clock, run(&d)).await;
            d
        }
    };
    let (off, on) = tokio::join!(cut(false), cut(true));
    assert_eq!(earlier_order(&off, "off").report_owed, Some(true));
    assert_eq!(follows(&on).report_owed, None);
    assert!(on.aws.report_complete()[0].report.is_some());
    let steps = report_of(&on).steps;
    assert_eq!((steps.len(), steps[1].is_not_run()), (2, true), "{steps:?}");
    let why = steps[1].not_run_reason().unwrap();
    assert!(!why.contains("next session"), "{why}");
}

/// A turn-complete that the service did not take is sent again when the report is over, before the word about the report.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_word_the_service_did_not_take_is_sent_again() {
    let g = gate("i1527-again");
    let d = rig(&gated(&g), true).await;
    d.aws.fail_complete(4);
    d.aws.fail_report_complete(2);
    with_gate(&d, &g, async {
        assert_eq!((d.aws.complete_attempts(), d.aws.complete().len()), (4, 0));
    })
    .await;
    follows(&d);
    assert!(d.aws.report_complete()[0].report.is_some());
    let paths: Vec<String> = d
        .aws
        .completion_keys()
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| p.contains("complete"))
        .collect();
    let want = [
        vec!["/internal/turn-complete"; 5],
        vec!["/internal/report-complete"; 3],
    ]
    .concat();
    assert_eq!(paths, want);
}

/// The user's cancel that the worker reads once the turn has ended stops the report within seconds. The label was said and stays.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_cancel_after_the_turn_stops_the_report_and_not_the_delivery() {
    let d = rig(&format!("sleep 45\n{PASS}"), true).await;
    d.aws.cancel_on(EventType::TurnEnded);
    let began = tokio::time::Instant::now();
    run(&d).await;
    assert!(
        began.elapsed() < Duration::from_secs(40),
        "the command was not waited for"
    );
    follows(&d);
    assert!(d.aws.report_complete()[0].report.is_some());
    assert!(report_of(&d).steps.iter().all(|s| s.is_not_run()));
    let ended = d.events_of(EventType::TurnEnded)[0]["directOutcome"].clone();
    assert_eq!(ended, DirectOutcome::ReportedDone.as_str());
}

/// A report whose store fails is told as one that is not there.
#[tokio::test(flavor = "multi_thread")]
async fn i1527_a_report_that_was_not_stored_is_told_without_a_record() {
    let d = rig(PASS, true).await;
    d.aws.fail_puts("test-report.json", 50);
    run(&d).await;
    follows(&d);
    assert_eq!(d.aws.report_complete()[0].report, None);
}
