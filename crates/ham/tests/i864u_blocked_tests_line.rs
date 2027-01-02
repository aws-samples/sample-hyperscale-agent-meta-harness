//! Issue 864: the card of a run that ended without a zip has the `Tests` line of a finished run. A blocked run has no zip, so `ham` reads the
//! summary of its report from the stage (`GET /v1/runs/{runId}/test-report`, the real control-api handler over the store of the stand-in).
//! `ham watch` and the terminal app show the line; a run without a report, and a stage before the route, show nothing new. A paused run was
//! delivered: its zip holds the report, and a test pins that its card keeps the line.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, perform};
use harness_protocol::direct::{DirectOutcome, TestReport, s3};
use harness_protocol::envelope::EventType;
use harness_protocol::goal::GoalStatus;
use home::{ham, home, new_run, text};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use std::io::Write;
use std::sync::Arc;
use support::{Fake, REGION, creds};

const REASON: &str = "bundle validation failed: workflow-file .github/workflows/ci.yml";
const WORDS: &str = "repository tests pass in a clean checkout: 12 of 12.";

/// The checked report of `run`, with its summary set, as run-session stores it.
fn report(run: &str, command: &str) -> Vec<u8> {
    let mut r: TestReport = serde_json::from_value(json!({
        "schemaVersion": 1, "runId": run, "headSha": "0123456789abcdef0123456789abcdef01234567", "status": "ran", "durationMs": 900,
        "steps": [{"role": "test", "source": "detected", "command": command, "exitCode": 0, "timedOut": false, "durationMs": 800,
            "counts": {"passed": 12, "failed": 0, "skipped": 0}, "countsFrom": "pytest", "outputTail": "", "outputTruncated": false}]
    }))
    .unwrap();
    r.summary = Some(r.summary());
    serde_json::to_vec(&r).unwrap()
}

/// A blocked run, with its report in the stage's bucket when `with_report`.
async fn blocked(fake: &Fake, label: &str, with_report: bool) -> String {
    let run = new_run(fake, label).await;
    fake.mem
        .block_direct_run(&run, REASON, Some(DirectOutcome::ReportedDone));
    if with_report {
        let body = report(&run, "python3 -m pytest -q");
        fake.mem
            .put_object(&s3::evidence_test_report_key(&run), body);
    }
    run
}

/// The lines of `ham watch <run>` that name tests; the card is there.
async fn watched(fake: &Fake, run: &str, code: i32) -> Vec<String> {
    let h = home(fake, "i864u-card");
    let o = ham(&h, &["watch", run]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(code), "{out}{}", text(&o.stderr));
    assert!(out.contains("\nZip       "), "the card is printed: {out}");
    out.lines()
        .filter(|l| l.starts_with("Tests "))
        .map(str::to_string)
        .collect()
}

/// The run screen after the app has done every effect of opening `run`.
async fn screen(fake: &Fake, run: &str, zip: bool) -> String {
    let plane = HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap();
    let api = Api::new(Arc::new(plane));
    let dir = support::scratch("i864u-app");
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let mut todo = app.open_run(run);
    while let Some(e) = todo.pop() {
        assert!(
            zip || !matches!(e, Effect::Download { .. }),
            "a blocked run has nothing to download"
        );
        if let Some(m) = perform(&api, &dir, e).await {
            todo.extend(app.update(m));
        }
    }
    let mut t = Terminal::new(TestBackend::new(160, 50)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let rows = (0..50).map(|y| (0..160).map(|x| buf[(x, y)].symbol()).collect::<String>());
    rows.collect::<Vec<_>>().join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_the_card_of_a_blocked_run_shows_its_tests() {
    let fake = Fake::start().await;
    let run = blocked(&fake, "i864u-blocked", true).await;
    assert_eq!(
        watched(&fake, &run, 12).await,
        [format!("Tests     {WORDS}")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_the_blocked_card_of_the_terminal_app_shows_its_tests() {
    let fake = Fake::start().await;
    let run = blocked(&fake, "i864u-blocked-app", true).await;
    let text = screen(&fake, &run, false).await;
    assert!(text.contains(REASON), "TRIGGER PRESENT: {text}");
    assert!(text.contains(&format!("Tests     {WORDS}")), "{text}");
}

/// The line can name a command, and nothing scanned this report for secrets as a zip is scanned: a token-shaped word is hidden.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_a_token_in_a_command_is_hidden_on_the_card() {
    let fake = Fake::start().await;
    let run = blocked(&fake, "i864u-token", false).await;
    let word = format!("ghp_{}", "A1b2".repeat(9));
    let mut r: TestReport =
        serde_json::from_slice(&report(&run, &format!("pytest --with {word}"))).unwrap();
    r.steps[0].exit_code = Some(1);
    r.summary = Some(r.summary());
    let body = serde_json::to_vec(&r).unwrap();
    fake.mem
        .put_object(&s3::evidence_test_report_key(&run), body);
    let lines = watched(&fake, &run, 12).await;
    assert!(lines[0].contains("`pytest --with "), "{lines:?}");
    assert!(!lines[0].contains(&word), "{lines:?}");
    let text = screen(&fake, &run, false).await;
    assert!(
        text.contains("pytest --with") && !text.contains(&word),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_a_blocked_run_without_a_report_shows_nothing_new() {
    let fake = Fake::start().await;
    let run = blocked(&fake, "i864u-none", false).await;
    assert_eq!(watched(&fake, &run, 12).await, Vec::<String>::new());
    let text = screen(&fake, &run, false).await;
    assert!(text.contains(REASON) && !text.contains("Tests  "), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i864u_the_card_of_a_paused_run_shows_the_tests_of_its_zip() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i864u-paused").await;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let name = format!("calc-{run}-0123456/evidence/test-report.json");
    w.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(&report(&run, "python3 -m pytest -q")).unwrap();
    let zip = w.finish().unwrap().into_inner();
    let size = zip.len();
    let (id, sha) = fake.mem.deliverable(&run, zip);
    for (t, v) in [
        (
            EventType::GoalStatus,
            json!({"status": "paused", "phase": "delivering"}),
        ),
        (
            EventType::DeliveryReady,
            json!({"artifactId": id, "sha256": sha, "sizeBytes": size}),
        ),
        (EventType::RunCompleted, json!({"status": "paused"})),
    ] {
        fake.mem.harness(&run, t, v);
    }
    let text = screen(&fake, &run, true).await;
    assert!(text.contains(&format!("Tests     {WORDS}")), "{text}");
    let code = ham_core::exit::exit_code(Some(GoalStatus::Paused));
    assert_eq!(
        watched(&fake, &run, code).await,
        [format!("Tests     {WORDS}")]
    );
}

/// Issue 1541: a blocked run has no zip, so its line sends nobody to a file of one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1541_the_line_of_a_blocked_run_names_no_file_of_a_zip() {
    let fake = Fake::start().await;
    let run = blocked(&fake, "i1541-evidence", false).await;
    let mut r: TestReport = serde_json::from_slice(&report(&run, "pytest -q")).unwrap();
    let left = harness_protocol::test_report::file_left_out_line(2, 102);
    r.steps[0].output_tail = left;
    let summary = r.summary();
    let file = "EVIDENCE.md";
    assert!(summary.sentence().contains(file), "TRIGGER PRESENT");
    r.summary = Some(summary);
    let body = serde_json::to_vec(&r).unwrap();
    fake.mem
        .put_object(&s3::evidence_test_report_key(&run), body);
    let lines = watched(&fake, &run, 12).await;
    assert!(lines[0].contains("left out 2 of the 102"), "{lines:?}");
    assert!(!lines[0].contains(file), "{lines:?}");
    assert!(lines[0].ends_with('.'), "{lines:?}");
}

/// Issue 1541: nor do the sentences of a report with more commands than they name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1541_the_line_of_a_blocked_run_names_no_file_for_the_commands_it_counts() {
    use harness_protocol::direct::{TestCommandSource, TestReportStatus, TestStep, TestStepRole};
    let fake = Fake::start().await;
    let file = "evidence/test-report.json";
    for (label, stopped, says) in [
        ("i1541-more", false, "3 more commands have no result;"),
        ("i1541-cut", true, "more finished and more."),
    ] {
        let run = blocked(&fake, label, false).await;
        let mut r: TestReport = serde_json::from_slice(&report(&run, "make a")).unwrap();
        let first = r.steps[0].clone();
        if stopped {
            r.steps = (1..=20)
                .map(|n| TestStep {
                    command: format!("make t{n}"),
                    ..first.clone()
                })
                .collect();
            r.steps.push(TestStep {
                command: "make slow".into(),
                exit_code: None,
                timed_out: true,
                duration_ms: 300_007,
                limit_s: Some(300),
                counts: None,
                counts_from: None,
                ..first
            });
            r.status = TestReportStatus::TimedOut;
            r.reason = Some("`make slow` was stopped after 300 s".into());
        } else {
            r.steps[0].exit_code = Some(1);
            r.steps.extend((1..=5).map(|n| {
                let why = format!("its result in session {n} could not be read");
                let from = TestCommandSource::TestCommandFile;
                TestStep::not_run(TestStepRole::Test, from, &format!("make t{n}"), &why, None)
            }));
        }
        let summary = r.summary();
        assert!(
            summary.sentence().contains(file),
            "TRIGGER PRESENT: {}",
            summary.sentence()
        );
        r.summary = Some(summary);
        let body = serde_json::to_vec(&r).unwrap();
        fake.mem
            .put_object(&s3::evidence_test_report_key(&run), body);
        let lines = watched(&fake, &run, 12).await;
        assert!(!lines[0].contains(file), "{lines:?}");
        assert!(lines[0].contains(says), "{lines:?}");
    }
}

/// Issue 1541: a stage that did not answer is asked again with the next read of the run, three times at most; a run without a report is asked
/// about once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1541_the_terminal_app_asks_again_for_a_report_it_could_not_read() {
    use std::sync::atomic::Ordering;
    let fake = Fake::start().await;
    for (label, with_report, down, asked) in [
        ("i1541-again", true, 1, 2),
        ("i1541-once", false, 0, 1),
        ("i1541-never", true, usize::MAX, 3),
    ] {
        let run = blocked(&fake, label, with_report).await;
        let plane = HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap();
        let api = Api::new(Arc::new(plane)).with_retry(Retry {
            attempts: 1,
            base: std::time::Duration::from_millis(1),
        });
        let dir = support::scratch(label);
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        let mut todo = app.open_run(&run);
        let mut reads = 0;
        for _ in 0..10 {
            while let Some(e) = todo.pop() {
                let read = matches!(e, Effect::ReadTests { .. });
                reads += usize::from(read);
                let fails = u32::from(read && reads <= down);
                fake.faults.v1_fail_from.store(fails, Ordering::SeqCst);
                let answer = perform(&api, &dir, e).await;
                fake.faults.v1_fail_from.store(0, Ordering::SeqCst);
                if let Some(m) = answer {
                    todo.extend(app.update(m));
                }
            }
            todo = app.tick();
        }
        assert_eq!(reads, asked, "{label}");
        // Who opens the run again gets another try, also without another run in between; an answer that came stays.
        todo.extend(app.open_run(&run));
        let mut read = false;
        while let Some(e) = todo.pop() {
            read |= matches!(e, Effect::ReadTests { .. });
            if let Some(m) = perform(&api, &dir, e).await {
                todo.extend(app.update(m));
            }
        }
        assert_eq!(read, asked == 3, "{label} opened again");
    }
}
