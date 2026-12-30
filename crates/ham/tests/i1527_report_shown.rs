//! Issue 1527: who watches a run that is delivered before its clean-checkout test report sees the result when it comes. The terminal app (a
//! `ham watch` on a terminal is the terminal app) takes the zip with the report when the run says that the report has ended, and shows the `Tests`
//! line with the result. A `ham` that a script runs ends at the delivery, and the one `Tests` line of its card says how the result comes. The
//! app runs its own effects against the local `/v1` API; the script's case runs the real binary.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, perform};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::{TestReport, TestReportStatus, report_not_ready_reason};
use harness_protocol::envelope::EventType;
use harness_protocol::store::{ArtifactKind, s3};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;
use support::{Fake, REGION, creds};

const RESULT: &str = "repository tests pass in a clean checkout: 12 of 12.";
const LATER: &str =
    "The clean-checkout test report is not in this zip; its result comes here when it is ready.";

fn zip_with(run: &str, report: &Value) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let name = format!("calc-{run}-abc1234/evidence/test-report.json");
    w.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(report.to_string().as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

/// The report in the first zip: it was not there yet.
fn not_ready(run: &str) -> Value {
    let why = Some(report_not_ready_reason(run));
    let head = "a".repeat(40);
    let report = TestReport::without_steps(run, &head, TestReportStatus::NotRun, why);
    serde_json::to_value(report).unwrap()
}

fn made(run: &str) -> Value {
    let mut report = not_ready(run);
    report["status"] = json!("ran");
    report.as_object_mut().unwrap().remove("reason");
    report["steps"] = json!([{"role": "test", "source": "test_command_file", "command": "make test", "exitCode": 0, "timedOut": false,
        "durationMs": 1000, "counts": {"passed": 12, "failed": 0, "skipped": 0}, "outputTail": "", "outputTruncated": false}]);
    report
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    let plane = HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap();
    Api::new(Arc::new(plane))
}

/// The terminal app on the screen of a delivered run whose report has not ended.
struct World {
    fake: Arc<Fake>,
    run: String,
    dir: support::Scratch,
    app: App,
    /// The zips the app asked for.
    asked: usize,
}

impl World {
    async fn new(label: &str) -> Self {
        let fake = Fake::start().await;
        let run = home::new_run(&fake, label).await;
        {
            let mut g = fake.mem.inner.lock().unwrap();
            g.no_pr = true;
            g.deliverable = Some(zip_with(&run, &not_ready(&run)));
        }
        fake.mem.complete_run(&run, true).unwrap();
        Self {
            fake,
            run,
            dir: support::scratch(label),
            app: App::new_direct("n".into(), None, DirectSettings::default()),
            asked: 0,
        }
    }

    async fn open(&mut self) {
        let first = self.app.open_run(&self.run);
        self.settle(first).await;
    }

    /// Runs the reads and downloads of `effects` and of what their answers bring.
    async fn settle(&mut self, effects: Vec<Effect>) {
        let api = api(&self.fake);
        let mut queue: VecDeque<Effect> = effects.into();
        while let Some(e) = queue.pop_front() {
            if !matches!(
                e,
                Effect::Poll { .. } | Effect::Download { .. } | Effect::LoadDetail { .. }
            ) {
                continue;
            }
            self.asked += usize::from(matches!(e, Effect::Download { .. }));
            if let Some(msg) = perform(&api, &self.dir, e).await {
                queue.extend(self.app.update(msg));
            }
        }
    }

    /// Ten seconds of the app's timer, which is more than its longest wait between two reads.
    async fn wait(&mut self) {
        for _ in 0..10 {
            let effects = self.app.tick();
            self.settle(effects).await;
        }
    }

    fn second_zip(&self) {
        let key = s3::deliverable_key(&self.run, "python-calc", "abc1234-with-report");
        let bytes = zip_with(&self.run, &made(&self.run));
        let id = format!("zip-report-{}", &support::sha256_hex(&bytes)[..20]);
        self.fake
            .mem
            .object_as(&self.run, &id, &key, ArtifactKind::Zip, bytes);
    }

    fn report_ended(&self, packaged: bool) {
        let word = json!({"kind": "report-added", "report": "added", "packaged": packaged, "commented": false});
        self.fake
            .mem
            .harness(&self.run, EventType::RunWaiting, word);
    }

    /// The words on the screen, without the borders and the breaks of the lines.
    fn screen(&self) -> String {
        let mut t = Terminal::new(TestBackend::new(200, 60)).unwrap();
        t.draw(|f| self.app.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        let cell = |i: usize| buf.content()[i].symbol().to_string();
        let text: String = (0..buf.content().len()).map(cell).collect();
        let text = text.replace(|c| ('\u{2500}'..='\u{257f}').contains(&c), " ");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The card from its `Tests` line on.
    fn tests(&self) -> String {
        let screen = self.screen();
        let at = screen.find(" Tests ").expect("a Tests line");
        screen[at + 7..].to_string()
    }
}

#[tokio::test]
async fn i1527_the_app_shows_the_result_and_takes_the_zip_with_the_report_when_it_comes() {
    let mut w = World::new("i1527-shown").await;
    w.open().await;
    assert!(w.tests().starts_with(LATER), "{}", w.tests());
    w.second_zip();
    w.report_ended(true);
    w.wait().await;
    assert!(w.tests().starts_with(RESULT), "{}", w.tests());
    // The zip on the card is the one with the report, with its own digest and size.
    let name = format!("python-calc-{}-abc1234-with-report.zip", w.run);
    let bytes = std::fs::read(w.dir.join(&name)).unwrap();
    let sha = &support::sha256_hex(&bytes)[..12];
    let row = format!("{name} (sha256 {sha}, {} bytes)", bytes.len());
    let screen = w.screen();
    assert!(screen.contains(&row), "no {row} in {screen}");
    assert!(screen.contains("Outcome Cline reported done"), "{screen}");
    w.wait().await;
    assert_eq!(w.asked, 2, "each zip is taken once");
}

#[tokio::test]
async fn i1527_a_run_opened_after_its_report_ended_shows_the_result_at_once() {
    let mut w = World::new("i1527-late").await;
    w.second_zip();
    w.report_ended(true);
    w.open().await;
    assert!(w.tests().starts_with(RESULT), "{}", w.tests());
    assert_eq!(w.asked, 1);
}

#[tokio::test]
async fn i1527_o_opens_the_zip_that_is_on_the_card() {
    let mut w = World::new("i1527-open").await;
    w.second_zip();
    w.report_ended(true);
    w.open().await;
    let key = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE);
    let effects = w.app.handle_key(key);
    let [Effect::OpenDownload { artifact_id, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert!(artifact_id.starts_with("zip-report-"), "{artifact_id}");
}

#[tokio::test]
async fn i1527_a_report_that_ends_during_the_first_download_is_taken_after_it() {
    let mut w = World::new("i1527-during").await;
    let api = api(&w.fake);
    let opened = w.app.open_run(&w.run);
    let poll = opened
        .into_iter()
        .find(|e| matches!(e, Effect::Poll { .. }));
    let read = perform(&api, &w.dir, poll.unwrap()).await.unwrap();
    let effects = w.app.update(read);
    let first = effects
        .into_iter()
        .find(|e| matches!(e, Effect::Download { .. }));
    let answer = perform(&api, &w.dir, first.unwrap()).await.unwrap();
    // The app reads the word of the report before the first zip is there.
    w.second_zip();
    w.report_ended(true);
    w.wait().await;
    assert_eq!(w.asked, 0, "one download at a time");
    w.app.update(answer);
    w.wait().await;
    assert!(w.tests().starts_with(RESULT), "{}", w.tests());
    assert_eq!(w.asked, 1);
}

/// Nobody pressed a key for the download of the zip with the report, so it leaves the line of the person's last key alone.
#[tokio::test]
async fn i1527_the_download_nobody_asked_for_keeps_the_line_of_the_last_key() {
    for stored in [true, false] {
        let mut w = World::new("i1527-line").await;
        w.open().await;
        // `d`: the zip is fetched again, and the line under the card says so.
        let key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        let effects = w.app.handle_key(key);
        w.settle(effects).await;
        let line = format!("python-calc-{}-abc1234.zip (sha256 matched)", w.run);
        assert!(w.screen().contains(&line), "{}", w.screen());
        w.second_zip();
        if !stored {
            w.fake.mem.inner.lock().unwrap().objects.clear();
        }
        w.report_ended(true);
        w.wait().await;
        assert_eq!(w.asked, 3);
        assert!(w.screen().contains(&line), "{stored}: {}", w.screen());
    }
}

/// `d` while that zip downloads: its end answers the key.
#[tokio::test]
async fn i1527_d_during_the_download_of_the_report_is_told_how_it_ended() {
    let mut w = World::new("i1527-key").await;
    w.open().await;
    w.second_zip();
    w.report_ended(true);
    let api = api(&w.fake);
    let mut found = None;
    for _ in 0..10 {
        for e in w.app.tick() {
            if matches!(e, Effect::Poll { .. }) {
                let read = perform(&api, &w.dir, e).await.unwrap();
                let effects = w.app.update(read);
                found = found.or(effects
                    .into_iter()
                    .find(|e| matches!(e, Effect::Download { .. })));
            }
        }
    }
    let line = "The clean-checkout test report has ended; the zip with it is downloading.";
    assert!(w.tests().starts_with(line), "{}", w.tests());
    let key = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(w.app.handle_key(key).is_empty());
    assert!(w.screen().contains("the zip is already downloading"));
    let answer = perform(&api, &w.dir, found.unwrap()).await.unwrap();
    w.app.update(answer);
    let said = "abc1234-with-report.zip (sha256 matched)";
    assert!(w.screen().contains(said), "{}", w.screen());
    assert!(w.tests().starts_with(RESULT), "{}", w.tests());
}

#[tokio::test]
async fn i1527_a_second_zip_that_was_not_made_or_not_taken_is_said_and_not_asked_for_again() {
    let mut w = World::new("i1527-none").await;
    w.open().await;
    w.report_ended(false);
    w.wait().await;
    let line = "The zip with the clean-checkout test report was not made.";
    assert!(w.tests().starts_with(line), "{}", w.tests());
    assert_eq!(w.asked, 1);

    let mut w = World::new("i1527-failed").await;
    w.open().await;
    w.second_zip();
    w.fake.mem.inner.lock().unwrap().objects.clear();
    w.report_ended(true);
    w.wait().await;
    w.wait().await;
    let line = "The clean-checkout test report has ended; d downloads the zip with it.";
    assert!(w.tests().starts_with(line), "{}", w.tests());
    assert_eq!(w.asked, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1527_a_script_ends_at_the_delivery_and_its_card_says_how_the_result_comes() {
    let fake = Fake::start_with(true).await;
    const ANY: &str = "01K6A0000000000000000000S7";
    fake.mem.inner.lock().unwrap().deliverable = Some(zip_with(ANY, &not_ready(ANY)));
    let h = home::home(&fake, "i1527-script");
    // No setting: the run is delivered first. The word that the report has ended never comes.
    let words = ["Repair the parser", "--s3-only", "--direct", "--no-rules"];
    let o = home::ham(&h, &words).await;
    let (out, err) = (home::text(&o.stdout), home::text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{err}");
    let start = fake.mem.posts("/v1/direct/runs").remove(0);
    assert!(start.query.contains("reportAfter=1"), "{}", start.query);
    let tests: Vec<&str> = out.lines().filter(|l| l.starts_with("Tests ")).collect();
    let line = format!(
        "Tests     The clean-checkout test report is not in this zip: {}.",
        report_not_ready_reason(ANY)
    );
    assert_eq!(tests, [line], "{out}");
}

/// Issue 1541: the last step of a late report failed for good, so no event says how it ended. The line waits for as long as the states of the
/// run machine can take, and then says that no result came.
#[tokio::test]
async fn i1541_a_result_that_never_comes_is_said_once_no_report_can_still_run() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../statemachines/direct.asl.json"
    );
    let machine: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let of = |state: &str, member: &str| machine["States"][state].pointer(member)?.as_i64();
    let once = |state: &str| of(state, "/TimeoutSeconds").unwrap();
    let tries = |state: &str| of(state, "/Retry/0/MaxAttempts").unwrap() + 1;
    // `AwaitReport` is tried again only when it could not begin to wait.
    let behind = ["AddReport", "PackageReport", "PostReport", "ReportAdded"];
    let longest: i64 = behind.iter().map(|s| once(s) * tries(s)).sum();
    let longest = longest + once("AwaitReport");

    let mut w = World::new("i1541-never").await;
    let ended = parse_utc_unix("2026-09-25T20:00:00Z").unwrap();
    w.app.set_now(ended + longest);
    w.open().await;
    w.wait().await;
    assert!(w.tests().starts_with(LATER), "{}", w.tests());
    w.app.set_now(ended + longest + 3_600);
    w.wait().await;
    let line = format!(
        "No result of the clean-checkout test report came; `ham pull {}` downloads the newest zip.",
        w.run
    );
    assert!(w.tests().starts_with(&line), "{}", w.tests());
    assert_eq!(w.asked, 1);
    // Pins what stays: a word that comes all the same is taken.
    w.second_zip();
    w.report_ended(true);
    w.wait().await;
    assert!(w.tests().starts_with(RESULT), "{}", w.tests());
}

/// Issue 1541: a run opened long after its report ended without a second zip never says that no result came: the event is there.
#[tokio::test]
async fn i1541_a_report_that_ended_long_ago_is_not_said_to_be_missing() {
    let mut w = World::new("i1541-late").await;
    let ended = parse_utc_unix("2026-09-25T20:00:00Z").unwrap();
    w.app.set_now(ended + 86_400);
    w.report_ended(false);
    w.open().await;
    assert!(!w.tests().starts_with("No result"), "{}", w.tests());
    w.wait().await;
    let line = "The zip with the clean-checkout test report was not made.";
    assert!(w.tests().starts_with(line), "{}", w.tests());
}
