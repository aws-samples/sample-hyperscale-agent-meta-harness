//! Review of issue 1339 (finding 2): agentd's owed check reads `slice.reportSessionOk`, the run's time after this session, not `last`. The
//! repair session after a secret-scan refusal is the run's last (`last: true`), and run-session says when the run still has time for a
//! report session after it; a repair session whose own time is then too short for the clean-checkout test report stores no report and
//! says it is owed. Without the member it keeps today's skip (`REPORT_SKIPPED_NO_TIME`). Review finding 6: the report session with the
//! product's module set (`Hooks::standard`) makes no new commit and its report is of the head it restored. The whole agent runs in
//! process against the fake AWS and the fake ACP engine, with no sandbox of its own (the `uid` mode of the test configuration).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{BUCKET, Direct, Opts, RUN};
use harness_protocol::direct::{
    DirectOutcome, DirectSlice, DirectSummary, REPORT_SKIPPED_NO_TIME, SecretFinding, TestReport,
    TestReportStatus, s3 as keys, validate_direct_invocation,
};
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

fn summary_t(d: &Direct, turn: u32) -> DirectSummary {
    serde_json::from_slice(&d.aws.get(&keys::summary_key_t(RUN, turn)).unwrap()).unwrap()
}

/// Session 1 of the run: the engine leaves the `report_green` tree in a session with time for its report; the bundle, its head and the
/// run's base are what the service hands the next session.
async fn engine_session() -> (Vec<u8>, String, String) {
    let d1 = Direct::start(Opts {
        scenario: "report_green",
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let resp = run(&d1).await;
    let s = d1.summary();
    let head = resp.last_commit_sha.expect("session 1 delivered a head");
    let base = s.git.base_sha.clone().expect("session 1 has a base");
    let bundle = d1
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("session 1 bundled its work");
    (bundle, head, base)
}

/// Session 2 of the run, restoring session 1's head, with `timeout_s` of its own and the slice `slice` (its restore members are set here).
async fn second_session(timeout_s: u32, slice: DirectSlice) -> (Direct, String) {
    let (bundle, head, base) = engine_session().await;
    let mut d2 = Direct::start(Opts {
        scenario: "report_green",
        timeout_s,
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
        base_sha: Some(base),
        restore_head: Some(head.clone()),
        sessions_before: Some(1),
        ..slice
    });
    validate_direct_invocation(&d2.req).expect("the invocation of session 2 is valid");
    (d2, head)
}

/// A slice of session 2: the run's last, naming one finding of the secret scan when `findings` is set; `report_session_ok` as given.
fn later(findings: bool, report_session_ok: bool) -> DirectSlice {
    DirectSlice {
        last: true,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: if findings {
            vec![SecretFinding {
                rule_id: "generic-api-key".into(),
                path: "docs/notes.md".into(),
                line: 3,
                commit: "e".repeat(40),
            }]
        } else {
            Vec::new()
        },
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d1339rfix_a_repair_session_that_runs_short_of_time_with_run_time_after_it_owes_the_report()
{
    let (d, _) = second_session(100, later(true, true)).await;
    run(&d).await;
    // TRIGGER PRESENT: the repair session is the run's last and the engine ended it itself on a delivered head, with 100 s of its own.
    let s = summary_t(&d, 2);
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    assert!(d.req.slice.as_ref().unwrap().last);
    assert!(
        report_t(&d, 2).is_none(),
        "no skipped report is stored: a report session makes it: {:?}",
        report_t(&d, 2)
    );
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].report_owed, Some(true), "{:?}", complete[0]);
    assert_eq!(complete[0].handoff, None);
}

/// A pin of the behaviour the base already had: a repair session with no run time after it keeps today's skip and sentence.
#[tokio::test(flavor = "multi_thread")]
async fn d1339rfix_a_repair_session_with_no_run_time_after_it_skips_with_todays_sentence() {
    let (d, head) = second_session(100, later(true, false)).await;
    run(&d).await;
    let r = report_t(&d, 2).expect("a report that says it was skipped is stored");
    assert_eq!(r.status, TestReportStatus::NotRun, "{r:?}");
    assert_eq!(r.head_sha, head);
    assert!(r.steps.is_empty(), "{r:?}");
    assert_eq!(r.reason.as_deref(), Some(REPORT_SKIPPED_NO_TIME));
    assert_eq!(d.aws.complete()[0].report_owed, None);
}

/// Review finding 6 (a pin, not a change): the report session with the product's module set (no `Deps.hooks`, so the driver registers
/// `Hooks::standard`) starts no engine, delivers the head it restored with no new commit, and its report is of that head.
#[tokio::test(flavor = "multi_thread")]
async fn d1339rfix_the_report_session_with_the_standard_modules_delivers_the_restored_head() {
    let (d2, head) = second_session(
        3600,
        DirectSlice {
            report_only: true,
            ..later(false, false)
        },
    )
    .await;
    let resp = agentd::direct::run_with(&d2.app, d2.req.clone(), &Deps::default()).await;
    assert!(
        d2.prompts_received().is_empty(),
        "the engine got no prompt: {}",
        d2.fake_engine_log()
    );
    assert_eq!(
        resp.last_commit_sha.as_deref(),
        Some(head.as_str()),
        "the delivered sha is the restored head: {resp:?}"
    );
    assert_eq!(
        summary_t(&d2, 2).git.head_sha.as_deref(),
        Some(head.as_str())
    );
    let r = report_t(&d2, 2).expect("the report session stored its report");
    assert_eq!(r.head_sha, head);
}

/// Review finding 4 (a pin of what the user guide says): the report session's own end is the harness's stop, one of the 15 labels,
/// `<engine> stopped: the harness ended the run (<reason>)`, whose reason begins with the words the guide quotes.
#[tokio::test(flavor = "multi_thread")]
async fn d1339rfix_the_report_sessions_own_end_reads_as_the_harness_stop_the_guide_quotes() {
    let (d2, _) = second_session(
        3600,
        DirectSlice {
            report_only: true,
            ..later(false, false)
        },
    )
    .await;
    run(&d2).await;
    let s = summary_t(&d2, 2);
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    assert!(
        s.label.starts_with(
            "Cline stopped: the harness ended the run (this session made only the clean-checkout test report"
        ),
        "{}",
        s.label
    );
}
