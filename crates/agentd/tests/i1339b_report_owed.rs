//! Issue 1339 (done-when 2): agentd's half of the report session. A session whose own time is too short for the clean-checkout test report
//! (`report::report_budget` gives none) and whose invocation says a report session fits after it (`slice.reportSessionOk`, which run-session
//! sets for an engine slice with `last` false; the slice helper below does the same) stores no report and says in turn-complete that the
//! report is owed (`reportOwed`). A session without a slice member, or without `reportSessionOk`, keeps today's skip (`REPORT_SKIPPED_NO_TIME`); a run the user cancelled makes no report. A session whose slice says `reportOnly` restores the
//! head it names, starts no engine, makes the report of that head with its own time and ends. The whole agent runs in process against
//! the fake AWS and the fake ACP engine, with no sandbox of its own (the `uid` mode of the test configuration).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{DEADLINE_MARGIN, MIN_BUDGET, ReportHook, Settings};
use direct_support::{BUCKET, Direct, Opts, RUN};
use harness_protocol::direct::{
    DirectOutcome, DirectSlice, MAX_DIRECT_TIMEOUT_S, REPORT_SKIPPED_NO_TIME, TestReport,
    TestReportStatus, s3 as keys, validate_direct_invocation,
};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::{InvocationResponse, RepoSource};
use std::sync::Arc;
use std::time::Duration;

fn settings() -> Settings {
    Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }
}

async fn run(d: &Direct) -> InvocationResponse {
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

fn report_t(d: &Direct, turn: u32) -> Option<TestReport> {
    let bytes = d.aws.get(&keys::test_report_key_t(RUN, turn))?;
    Some(serde_json::from_slice(&bytes).unwrap())
}

/// The slice of an engine session as run-session plans it: a session with a slice after it (`last` false) has time for a report session
/// after it too (`reportSessionOk`, review of issue 1339).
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

/// A first session whose deadline is 100 s after its start: the report step begins with less than the margin and the floor left.
async fn short_session(member: Option<DirectSlice>) -> (Direct, InvocationResponse) {
    let mut d = Direct::start(Opts {
        scenario: "report_green",
        timeout_s: 100,
        ..Opts::default()
    })
    .await;
    d.req.slice = member;
    let resp = run(&d).await;
    (d, resp)
}

#[test]
fn i1339b_the_session_cap_and_the_reports_margin_and_floor_keep_their_values() {
    assert_eq!(MAX_DIRECT_TIMEOUT_S, 27_900);
    assert_eq!(DEADLINE_MARGIN, Duration::from_secs(180));
    assert_eq!(MIN_BUDGET, Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339b_a_session_with_run_time_after_it_and_too_little_of_its_own_stores_no_report_and_says_it_is_owed()
 {
    let (d, resp) = short_session(Some(slice(false))).await;
    // TRIGGER PRESENT: the engine ended the run itself and a head was delivered, so the report step was asked.
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert!(resp.bundle_uri.is_some() && resp.last_commit_sha.is_some());
    assert!(
        report_t(&d, 1).is_none(),
        "no skipped report is stored: the report session makes it"
    );
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].report_owed, Some(true), "{:?}", complete[0]);
    assert_eq!(
        complete[0].handoff, None,
        "the engine ended the run: no hand-over"
    );
    assert!(
        d.log.lines().join("\n").contains("direct report owed"),
        "{}",
        d.log.lines().join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339b_the_last_session_and_a_run_of_one_session_keep_todays_skip_and_sentence() {
    for member in [Some(slice(true)), None] {
        let (d, _) = short_session(member.clone()).await;
        let r = report_t(&d, 1).expect("a report that says it was skipped is stored");
        assert_eq!(r.status, TestReportStatus::NotRun, "{member:?}: {r:?}");
        assert!(r.steps.is_empty(), "{r:?}");
        assert_eq!(r.reason.as_deref(), Some(REPORT_SKIPPED_NO_TIME));
        assert_eq!(d.aws.complete()[0].report_owed, None, "{member:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339b_a_cancelled_session_with_run_time_after_it_makes_no_report_and_owes_none() {
    let mut d = Direct::start(Opts {
        scenario: "report_green",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    d.req.slice = Some(slice(false));
    d.aws.cancel_on(EventType::TurnStarted);
    run(&d).await;
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedByUser);
    assert!(
        report_t(&d, 1).is_none(),
        "the user stopped the run: no report"
    );
    assert_eq!(d.aws.complete()[0].report_owed, None);
}

/// Session 1 of a run whose report session follows: the engine leaves the `report_green` tree, the session owes the report, and the
/// service would hand the bundle, its head and the run's base to session 2.
async fn engine_session() -> (Vec<u8>, String, String) {
    let (d1, resp) = short_session(Some(slice(false))).await;
    assert_eq!(d1.aws.complete()[0].report_owed, Some(true));
    let s = d1.summary();
    let head = resp.last_commit_sha.expect("session 1 delivered a head");
    let base = s.git.base_sha.clone().expect("session 1 has a base");
    let bundle = d1
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("session 1 bundled its work");
    (bundle, head, base)
}

/// The report session: session 2, the run's last, whose slice says `reportOnly` and names session 1's head.
async fn report_session(bundle: Vec<u8>, head: &str, base: &str) -> Direct {
    let mut d2 = Direct::start(Opts {
        scenario: "report_green",
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base.to_string()),
        restore_head: Some(head.to_string()),
        sessions_before: Some(1),
        report_only: true,
        report_session_ok: false,
        ..slice(true)
    });
    validate_direct_invocation(&d2.req).expect("the invocation of the report session is valid");
    d2
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339b_the_report_session_restores_the_head_starts_no_engine_and_its_report_has_steps() {
    let (bundle, head, base) = engine_session().await;
    let d2 = report_session(bundle, &head, &base).await;
    let resp = run(&d2).await;
    assert!(
        d2.prompts_received().is_empty(),
        "the engine got no prompt: {}",
        d2.fake_engine_log()
    );
    assert!(
        d2.fake_engine_log().is_empty(),
        "no engine was started: {}",
        d2.fake_engine_log()
    );
    let r = report_t(&d2, 2).expect("the report session stored its report");
    assert_eq!(r.run_id, RUN);
    assert_eq!(r.head_sha, head, "the report is of the head session 1 left");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert!(!r.steps.is_empty(), "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    // The session delivers the head it restored and changes nothing; its turn-complete names that head and owes nothing.
    assert_eq!(
        resp.last_commit_sha.as_deref(),
        Some(head.as_str()),
        "{resp:?}"
    );
    let complete = d2.aws.complete();
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].turn, 2);
    assert_eq!(complete[0].report_owed, None);
    assert_eq!(complete[0].handoff, None);
    assert!(
        complete[0]
            .output_pins
            .as_ref()
            .is_none_or(|p| p.test_report.is_some()),
        "a session that pins its objects pins the report: {:?}",
        complete[0].output_pins
    );
    let summary: harness_protocol::direct::DirectSummary =
        serde_json::from_slice(&d2.aws.get(&keys::summary_key_t(RUN, 2)).unwrap()).unwrap();
    assert_eq!(summary.git.head_sha.as_deref(), Some(head.as_str()));
    assert!(
        d2.log.lines().join("\n").contains("direct report session"),
        "{}",
        d2.log.lines().join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1339b_a_report_session_at_another_head_than_the_one_named_makes_no_report() {
    let (bundle, head, base) = engine_session().await;
    let wrong = "f".repeat(40);
    assert_ne!(wrong, head);
    let d2 = report_session(bundle, &wrong, &base).await;
    run(&d2).await;
    assert!(d2.fake_engine_log().is_empty(), "no engine was started");
    assert!(
        report_t(&d2, 2).is_none(),
        "no report of a head that is not the one named"
    );
    let s: harness_protocol::direct::DirectSummary =
        serde_json::from_slice(&d2.aws.get(&keys::summary_key_t(RUN, 2)).unwrap()).unwrap();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed);
}
