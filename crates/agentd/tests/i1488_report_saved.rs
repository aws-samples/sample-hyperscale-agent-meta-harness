//! Issue 1488: the clean-checkout test report never vanishes silently. Two delivered runs whose test commands ran the whole suite of a large
//! repository said "the report is saved with the run" and stored no report. The whole agent runs in process against the fake AWS and the
//! fake ACP engine, as in `direct_report.rs`, with a test command file of the run whose commands print a lot of plain text, so the report
//! is in the size class of the issue (about 2 MB). The report is stored whole, or without the commands' output when the whole one is
//! refused or its puts fail, or not at all; the `ended` progress event (kind `report`) comes after the store and says which.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{Direct, Opts, PutFailure, RUN};
use harness_protocol::direct::{
    DEFAULT_REPORT_TAIL_BYTES, MAX_REPORT_BYTES, MAX_REPORT_TAIL_BYTES, PROGRESS_REPORT,
    ReportProgress, ReportProgressState, TestReport, TestReportStatus, s3 as keys,
};
use harness_protocol::envelope::EventType;
use harness_protocol::output_pins::OutputPin;
use harness_protocol::runtime::InvocationResponse;
use std::sync::Arc;
use std::time::Duration;

/// Today's sentence of a report that ran and was stored whole, byte for byte.
pub(crate) const WHOLE_RAN: &str = "The repository's test commands ended; the report is saved with the run and goes into the zip when one is delivered.";

/// The words that say a report is in the store.
const SAVED_WORDS: &str = "is saved with the run";

pub(crate) fn settings(tail: usize) -> Settings {
    Settings {
        enabled: true,
        budget: Duration::from_secs(120),
        step: Duration::from_secs(60),
        tail,
        guess_workspace: true,
        guess_build: None,
    }
}

/// Ten commands, each printing 2,000 lines of 99 letters (200,000 bytes) and then a pytest summary of its own: the report of a whole
/// suite, about 2 MB, below the 2 MiB a PUT of the fake store takes.
pub(crate) fn ten_loud_commands() -> String {
    let line = "x".repeat(99);
    let mut file = String::from("# issue 1488: ten commands of a whole suite\n");
    for n in 1..=10 {
        file.push_str(&format!(
            "yes {line} | head -n 2000; echo \"{n} passed in 0.01s\"\n"
        ));
    }
    file
}

pub(crate) async fn start(test_command: String) -> Direct {
    Direct::start(Opts {
        scenario: "report_green",
        test_command: Some(test_command),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await
}

pub(crate) async fn run_with(d: &Direct, s: Settings) -> InvocationResponse {
    let hooks = Hooks::new(vec![Arc::new(ReportHook::new(s)) as Arc<dyn DirectHook>]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

pub(crate) fn stored(d: &Direct) -> Option<Vec<u8>> {
    d.aws.get(&keys::test_report_key(RUN))
}

pub(crate) fn report_of(d: &Direct) -> Option<TestReport> {
    stored(d).map(|b| serde_json::from_slice(&b).unwrap())
}

/// The payloads of the report events, in the order agentd wrote them.
pub(crate) fn progress_of(d: &Direct) -> Vec<ReportProgress> {
    d.events_of(EventType::TurnProgress)
        .iter()
        .filter(|v| v.get("kind").and_then(|k| k.as_str()) == Some(PROGRESS_REPORT))
        .map(|v| ReportProgress::from_value(v).unwrap())
        .collect()
}

/// The one `ended` event of the report; it is the last report event.
pub(crate) fn ended_of(d: &Direct) -> ReportProgress {
    let p = progress_of(d);
    let ended: Vec<&ReportProgress> = p
        .iter()
        .filter(|e| e.state == ReportProgressState::Ended)
        .collect();
    assert_eq!(ended.len(), 1, "{p:?}");
    assert_eq!(
        p.last().map(|e| e.state),
        Some(ReportProgressState::Ended),
        "{p:?}"
    );
    ended[0].clone()
}

/// The record of the report object that turn-complete carries.
pub(crate) fn pin_of(d: &Direct) -> Option<OutputPin> {
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1, "{complete:?}");
    complete[0]
        .output_pins
        .as_ref()
        .and_then(|p| p.test_report.clone())
}

/// Whether a report put waited out its pause while the `ended` event was already in the stream: the run goes on beside a watch of the
/// fake store's pauses. Returns how many pauses were seen without the event and whether one was seen with it.
async fn run_watching_the_ended_event(d: &Direct, s: Settings) -> (u32, bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = AtomicBool::new(false);
    let run = async {
        run_with(d, s).await;
        done.store(true, Ordering::SeqCst);
    };
    let watch = async {
        let (mut before, mut after) = (0u32, false);
        while !done.load(Ordering::SeqCst) {
            if d.aws.put_in_pause("test-report.json") {
                if progress_of(d)
                    .iter()
                    .any(|e| e.state == ReportProgressState::Ended)
                {
                    after = true;
                } else {
                    before += 1;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        (before, after)
    };
    let ((), seen) = tokio::join!(run, watch);
    seen
}

#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_whole_report_whose_puts_fail_three_times_is_stored_without_the_outputs_and_said_so()
 {
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.fail_puts("test-report.json", 3);
    // Every put of the report waits a second, so the stream can be read while one is in flight.
    d.aws.delay_puts("test-report.json", Duration::from_secs(1));
    let (before, after) =
        run_watching_the_ended_event(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    let r = report_of(&d).expect("the report without the outputs is in the store");
    // TRIGGER PRESENT: the three puts of the whole report were refused, and a fourth stored the shorter one.
    assert_eq!(d.aws.put_attempts(&key), 4);
    assert_eq!(r.status, TestReportStatus::Ran, "{:?}", r.status);
    assert_eq!(r.steps.len(), 10, "{}", r.steps.len());
    for (i, s) in r.steps.iter().enumerate() {
        let n = u32::try_from(i + 1).unwrap();
        assert_eq!(s.output_tail, "", "step {n}");
        assert!(s.output_truncated, "step {n}");
        assert_eq!(s.exit_code, Some(0), "step {n}");
        assert_eq!(s.counts.map(|c| c.passed), Some(n), "step {n}");
        assert_eq!(s.counts.map(|c| c.failed), Some(0), "step {n}");
        assert!(s.limit_s.is_some(), "step {n}");
    }
    let pin = pin_of(&d).expect("turn-complete carries the record of the stored report");
    assert!(pin.matches_body(&stored(&d).unwrap()));
    let ended = ended_of(&d);
    assert_eq!(ended.status, Some(TestReportStatus::Ran));
    assert_eq!(
        ended.text,
        "The test report is saved without the commands' output (the store refused it three times); it goes into the zip when one is delivered."
    );
    assert!(before > 0, "no put was seen in flight");
    assert!(!after, "the ended event came before a put of the report");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_report_whose_every_put_fails_says_it_could_not_be_saved_and_never_that_it_is_saved()
 {
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.fail_puts("test-report.json", 20);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    // TRIGGER PRESENT: every put was refused.
    assert!(
        d.aws.put_attempts(&key) >= 3,
        "{}",
        d.aws.put_attempts(&key)
    );
    assert!(stored(&d).is_none(), "nothing is stored");
    assert_eq!(pin_of(&d), None, "no record of a report");
    let ended = ended_of(&d);
    assert_eq!(
        ended.text,
        "The test report could not be saved (the store refused it three times), so the zip has none."
    );
    assert_eq!(ended.status, Some(TestReportStatus::NotRun), "{ended:?}");
    for (t, v) in d.aws.events() {
        let text = serde_json::to_string(&v).unwrap();
        assert!(!text.contains(SAVED_WORDS), "{t:?}: {text}");
    }
    for l in d.log.lines() {
        assert!(!l.contains(SAVED_WORDS), "{l}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1488_control_a_report_stored_whole_keeps_todays_sentence() {
    let d = start(ten_loud_commands()).await;
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    let key = keys::test_report_key(RUN);
    assert_eq!(d.aws.put_attempts(&key), 1);
    let bytes = stored(&d).expect("the whole report is in the store");
    assert!(bytes.len() > 2_000_000, "{}", bytes.len());
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r.steps.len(), 10);
    for s in &r.steps {
        assert!(s.output_tail.len() >= 200_000, "{}", s.output_tail.len());
        assert!(!s.output_truncated);
    }
    assert!(pin_of(&d).unwrap().matches_body(&bytes));
    let ended = ended_of(&d);
    assert_eq!(ended.status, Some(TestReportStatus::Ran));
    assert_eq!(ended.text, WHOLE_RAN);
}

/// A report whose first put was stored and whose answer was lost: the retry's 412 finds agentd's own object, so the whole report counts as
/// stored. It is never the report without the outputs and never a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_whole_report_whose_answer_was_lost_is_whole_never_the_shorter_one_and_no_conflict()
{
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.fail_puts_after_store(&key, 1, PutFailure::Status500);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert_eq!(d.aws.put_attempts(&key), 2);
    assert_eq!(d.aws.head_attempts(&key), 1);
    assert_eq!(d.aws.progress("upload-conflict").len(), 0);
    let r = report_of(&d).unwrap();
    assert!(
        r.steps
            .iter()
            .all(|s| !s.output_tail.is_empty() && !s.output_truncated)
    );
    assert!(pin_of(&d).unwrap().matches_body(&stored(&d).unwrap()));
    assert_eq!(ended_of(&d).text, WHOLE_RAN);
}

/// A foreign object at the key keeps today's path: one upload-conflict event, agentd's whole report written over it with its own record,
/// and the ended text of a whole report.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_foreign_object_keeps_its_one_conflict_event_and_the_replacement() {
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.put(&key, b"{\"forged\":true}".to_vec());
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert_eq!(
        d.aws.put_attempts(&key),
        2,
        "the refused put, then the replacement"
    );
    assert_eq!(d.aws.progress("upload-conflict").len(), 1);
    let r = report_of(&d).unwrap();
    assert_eq!(r.steps.len(), 10);
    assert!(r.steps.iter().all(|s| !s.output_tail.is_empty()));
    assert!(pin_of(&d).unwrap().matches_body(&stored(&d).unwrap()));
    assert_eq!(ended_of(&d).text, WHOLE_RAN);
}

/// A data folder that refuses the local write of the report (a folder stands where the file goes): the shorter report cannot be written
/// there either, so nothing is stored and the ended text says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_data_folder_that_refuses_the_local_write_says_the_report_could_not_be_saved() {
    let d = start(ten_loud_commands()).await;
    std::fs::create_dir_all(d.agent_data().join("test-report.json/held")).unwrap();
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert!(stored(&d).is_none());
    assert_eq!(pin_of(&d), None);
    assert_eq!(d.aws.put_attempts(&keys::test_report_key(RUN)), 0);
    let ended = ended_of(&d);
    assert_eq!(
        ended.text,
        "The test report could not be saved (it could not be written to the worker's disk), so the zip has none."
    );
    assert_eq!(ended.status, Some(TestReportStatus::NotRun));
}

/// A control of the cut and of its log line: five commands each print 4 MiB of lines made mostly of `"` and `\`, which JSON writes in two
/// bytes each, with the largest tail a stage may set, so the report before the cut is over 16 MiB. The stored object is within the bound,
/// parses, passes `validate` and marks a cut step; the log names the size before the cut and the size stored. On the base this test is red
/// by the log line only: the cut and the store already work there.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_report_over_the_bound_is_stored_cut_and_the_log_names_both_sizes() {
    let line = "\"\\".repeat(40);
    let mut file = String::from("# issue 1488: five commands of 4 MiB each\n");
    for n in 1..=5 {
        file.push_str(&format!(
            "yes '{line}' | head -c 4194304; echo; echo \"{n} passed in 0.01s\"\n"
        ));
    }
    let d = start(file).await;
    // The fake store takes a PUT of more than 2 MiB only when a hold is set for its key; this one goes on at once.
    d.aws.hold_put_body("test-report.json", 0);
    d.aws.release_put_body();
    run_with(&d, settings(MAX_REPORT_TAIL_BYTES)).await;
    let bytes = stored(&d).expect("the cut report is in the store");
    assert!(bytes.len() <= MAX_REPORT_BYTES, "{}", bytes.len());
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    r.validate(RUN, &r.head_sha).unwrap();
    assert_eq!(r.steps.len(), 5);
    assert!(r.steps.iter().any(|s| s.output_truncated));
    assert!(
        r.steps.iter().any(|s| !s.output_tail.is_empty()),
        "the whole report, cut, not the one without outputs"
    );
    assert!(pin_of(&d).unwrap().matches_body(&bytes));
    assert_eq!(ended_of(&d).text, WHOLE_RAN);
    let lines = d.log.lines();
    let cut = lines
        .iter()
        .find_map(|l| l.strip_prefix("direct report cut to fit: "))
        .unwrap_or_else(|| panic!("no line of the cut: {lines:?}"));
    let (before, after) = cut.split_once(" bytes, stored ").unwrap();
    let before: usize = before.parse().unwrap();
    let after: usize = after.strip_suffix(" bytes").unwrap().parse().unwrap();
    assert!(before > MAX_REPORT_BYTES, "{before}");
    assert_eq!(after, bytes.len());
}

/// The first two puts of the whole report are refused and the third is stored with its answer lost, so the three tries of the whole report
/// end in an error while the store holds it. The create-only put of the shorter report then meets a 412: the object there carries the whole
/// report's checksum, so the whole report counts as stored (its record names the object), never the shorter one and never a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_412_to_the_shorter_report_whose_object_is_the_whole_one_counts_as_whole() {
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.fail_puts("test-report.json", 2);
    d.aws.fail_puts_after_store(&key, 1, PutFailure::Status500);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    // TRIGGER PRESENT: the third try stored the whole report and its answer was lost; the fourth put met the stored object.
    assert_eq!(d.aws.put_attempts(&key), 4);
    assert_eq!(d.aws.progress("upload-conflict").len(), 0);
    let bytes = stored(&d).unwrap();
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert!(r.steps.iter().all(|s| !s.output_tail.is_empty()));
    let pin = pin_of(&d).expect("the record of the whole report");
    assert!(pin.matches_body(&bytes));
    assert_eq!(
        pin.version_id.as_deref(),
        Some(d.aws.versions_of(&key)[0].0.as_str())
    );
    assert_eq!(ended_of(&d).text, WHOLE_RAN);
}
