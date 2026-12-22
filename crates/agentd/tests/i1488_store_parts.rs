//! Issue 1488, the parts of the report's store that a whole run does not reach: the encoder (`store::encode`: pretty JSON within
//! `MAX_REPORT_BYTES`, else compact), the report without the commands' output (`store::without_outputs`) and what its summary keeps, a panic
//! of the report step (`store::caught`), and the store with no time left for the shorter report (`store::store`). The whole runs are in
//! `i1488_report_saved.rs`. The last section covers the paths of the store that the coverage of a CI round named (an encoder refusal, a
//! report that breaks its bounds, a 412 whose object is the shorter report, a foreign object that cannot be replaced) with the stand-ins
//! of the fake S3; they guard behaviour the base already had.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::creds::RefreshContext;
use agentd::direct::hooks::HookEnv;
use agentd::direct::report::store::{self, REPORT_STEP_FAILED, Saved, WHY_NO_TIME};
use agentd::events::{EventRecorder, TurnControls};
use agentd::time::{format_rfc3339, now_unix};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{
    MAX_REPORT_BYTES, MAX_REPORT_TAIL_BYTES, OWN_LIMIT_REASON, STILL_BUILDING_REASON,
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep, TestStepRole,
    TimedOutCommand, s3 as keys,
};
use std::time::Instant;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn step(n: u32, tail: &str) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: format!("python3 -m pytest -q tests/part_{n}"),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 900,
        limit_s: Some(300),
        counts: Some(TestCounts {
            passed: n,
            failed: 0,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: tail.to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn report(status: TestReportStatus, reason: Option<&str>, steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status,
        reason: reason.map(str::to_string),
        started_at: Some("2026-12-21T21:00:00Z".into()),
        duration_ms: 1_200,
        steps,
        summary: None,
    }
}

// ---- the encoder ------------------------------------------------------------------------------------------------------------

/// Five steps whose single-byte tails, each under `MAX_REPORT_TAIL_BYTES`, make the compact JSON exactly `MAX_REPORT_BYTES`.
fn at_the_bound() -> TestReport {
    let mut r = report(
        TestReportStatus::Ran,
        None,
        (1..=5).map(|n| step(n, "")).collect(),
    );
    let empty = serde_json::to_vec(&r).unwrap().len();
    let mut left = MAX_REPORT_BYTES - empty;
    let each = left.div_ceil(r.steps.len());
    assert!(each < MAX_REPORT_TAIL_BYTES, "{each}");
    let pad = "a".repeat(each);
    for s in &mut r.steps {
        let n = each.min(left);
        s.output_tail = pad[..n].to_string();
        left -= n;
    }
    r
}

#[test]
fn i1488_the_encoder_writes_a_report_at_the_compact_bound_compact_and_a_small_one_pretty() {
    let r = at_the_bound();
    assert_eq!(serde_json::to_vec(&r).unwrap().len(), MAX_REPORT_BYTES);
    assert!(serde_json::to_vec_pretty(&r).unwrap().len() > MAX_REPORT_BYTES);
    let (kept, bytes) = store::encode(r.clone()).unwrap();
    assert!(bytes.len() <= MAX_REPORT_BYTES, "{}", bytes.len());
    assert_eq!(bytes.len(), MAX_REPORT_BYTES, "the compact bytes");
    assert_eq!(kept, r);
    let back: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back, r);
    drop((kept, bytes, back, r));
    let small = report(
        TestReportStatus::Ran,
        None,
        vec![step(12, "12 passed in 0.31s\n")],
    );
    let (_, bytes) = store::encode(small.clone()).unwrap();
    assert_eq!(bytes, serde_json::to_vec_pretty(&small).unwrap());
}

#[test]
fn i1488_the_encoder_bounds_a_report_again_when_its_compact_bytes_are_over() {
    // Lines of `"` and `\`, which JSON writes in two bytes each: five tails of the largest size are over the bound in any form.
    let tail = "\"\\".repeat(MAX_REPORT_TAIL_BYTES / 2);
    let r = report(
        TestReportStatus::Ran,
        None,
        (1..=5).map(|n| step(n, &tail)).collect(),
    );
    drop(tail);
    assert!(serde_json::to_vec(&r).unwrap().len() > MAX_REPORT_BYTES);
    let (kept, bytes) = store::encode(r).unwrap();
    assert!(bytes.len() <= MAX_REPORT_BYTES, "{}", bytes.len());
    assert_eq!(serde_json::to_vec(&kept).unwrap(), bytes);
    assert!(kept.steps.iter().any(|s| s.output_truncated));
    kept.validate(RUN, HEAD).unwrap();
}

// ---- the report without the outputs, and what its summary keeps -------------------------------------------------------------

#[test]
fn i1488_the_report_without_outputs_keeps_steps_codes_counts_and_limits() {
    let mut cut = step(2, "");
    cut.output_truncated = true;
    let r = report(
        TestReportStatus::Ran,
        None,
        vec![step(1, "1 passed in 0.01s\n"), cut, step(3, "")],
    );
    let short = store::without_outputs(&r);
    assert_eq!(short.steps.len(), 3);
    for (a, b) in r.steps.iter().zip(&short.steps) {
        assert_eq!(b.output_tail, "");
        assert_eq!(
            (b.exit_code, b.counts, b.limit_s, &b.command),
            (a.exit_code, a.counts, a.limit_s, &a.command)
        );
    }
    // A step that had output is marked cut, a cut flag already set stays, and a step without output is not marked.
    let flags: Vec<bool> = short.steps.iter().map(|s| s.output_truncated).collect();
    assert_eq!(flags, [true, true, false]);
    assert_eq!(
        (short.status, short.summary.clone()),
        (TestReportStatus::Ran, None)
    );
    short.validate(RUN, HEAD).unwrap();
}

/// Summary pins: for a report with counts, one with a timed-out command and one still building, the summary of the report without outputs
/// keeps the counts and the timeout. What it loses is written down as the expected value: the still-building words come from the end of
/// the output, so the shorter report reads as a plain stop at the limit.
#[test]
fn i1488_the_summary_of_the_report_without_outputs_keeps_counts_and_the_timeout() {
    let counted = report(
        TestReportStatus::Ran,
        None,
        vec![
            step(4, "4 passed in 0.01s\n"),
            step(9, "9 passed in 0.02s\n"),
        ],
    );
    let s = store::without_outputs(&counted).summary();
    assert_eq!(s, counted.summary());
    assert_eq!(s.counts.map(|c| (c.passed, c.failed)), Some((9, 0)));
    let mut slow = step(1, "collected 3 items\n");
    (slow.timed_out, slow.exit_code, slow.counts, slow.limit_s) = (true, None, None, Some(30));
    let timed = report(
        TestReportStatus::TimedOut,
        Some(OWN_LIMIT_REASON),
        vec![slow],
    );
    let s = store::without_outputs(&timed).summary();
    let want = Some(TimedOutCommand {
        command: "python3 -m pytest -q tests/part_1".into(),
        after_s: 30,
    });
    assert_eq!(s.timed_out, want);
    assert_eq!(s, timed.summary());
    let mut building = step(
        1,
        "   Compiling calc v0.1.0 (/w)\n   Compiling serde v1.0.0\n",
    );
    building.command = "cargo test".into();
    (
        building.timed_out,
        building.exit_code,
        building.counts,
        building.limit_s,
    ) = (true, None, None, Some(30));
    let built = report(
        TestReportStatus::TimedOut,
        Some(OWN_LIMIT_REASON),
        vec![building],
    );
    let whole = built.summary();
    assert_eq!(whole.reason.as_deref(), Some(STILL_BUILDING_REASON));
    let s = store::without_outputs(&built).summary();
    assert_eq!(s.timed_out, whole.timed_out, "the timeout stays");
    // Lost: the still-building words. The shorter report keeps the worker's own reason.
    assert_eq!(s.reason.as_deref(), Some(OWN_LIMIT_REASON));
}

// ---- a panic of the report step -------------------------------------------------------------------------------------------

#[tokio::test]
async fn i1488_a_report_step_that_panics_gives_a_not_run_report_that_says_so() {
    let r = store::caught(
        async {
            if HEAD.len() == 40 {
                panic!("i1488: the report step fails");
            }
            report(TestReportStatus::Ran, None, vec![])
        },
        RUN,
        HEAD,
    )
    .await;
    assert_eq!(r.status, TestReportStatus::NotRun);
    assert_eq!(r.reason.as_deref(), Some(REPORT_STEP_FAILED));
    assert!(r.steps.is_empty());
    r.validate(RUN, HEAD).unwrap();
    let fine = store::caught(
        async { report(TestReportStatus::NoCommand, None, vec![]) },
        RUN,
        HEAD,
    )
    .await;
    assert_eq!(fine.status, TestReportStatus::NoCommand);
}

// ---- the store, outside a whole run ------------------------------------------------------------------------------------------

/// A hook environment of the rig whose credential store holds the run's credentials when `creds` is set.
async fn env_of(d: &Direct, creds: bool) -> HookEnv {
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
    std::fs::create_dir_all(&env.agent_data).unwrap();
    if creds {
        d.app
            .creds
            .install(
                RefreshContext {
                    run_id: RUN.into(),
                    agent_id: "direct".into(),
                    runtime_session_id: d.req.runtime_session_id.clone(),
                    internal_api_url: d.req.internal_api_url.clone(),
                    region: d.req.region.clone(),
                },
                common::creds(&format_rfc3339(now_unix() + 3600)),
                d.req.nonce.clone(),
            )
            .await;
    }
    env
}

#[tokio::test(flavor = "multi_thread")]
async fn i1488_the_paths_the_store_reaches_without_a_run() {
    let d = Direct::start(Opts::default()).await;
    let small = || report(TestReportStatus::Ran, None, vec![step(3, "3 passed\n")]);
    // No credentials for the store: neither report can be put.
    let env = env_of(&d, false).await;
    let up = store::store(&env, small(), HEAD, None).await;
    assert_eq!(
        up.saved,
        Saved::Not {
            why: store::WHY_NO_CREDENTIALS
        }
    );
    assert_eq!(up.conflict, None);
    // Every put fails and the driver's ceiling has already ended: no time is left for the shorter report, so only the three whole puts.
    let env = env_of(&d, true).await;
    let key = keys::test_report_key_t(RUN, env.turn);
    d.aws.fail_puts("test-report.json", 20);
    let up = store::store(&env, small(), HEAD, Some(Instant::now())).await;
    assert_eq!(up.saved, Saved::Not { why: WHY_NO_TIME });
    assert_eq!(d.aws.put_attempts(&key), 3);
    let (status, text) =
        agentd::direct::report::progress::ended_text(TestReportStatus::Ran, &up.saved);
    assert_eq!(status, TestReportStatus::NotRun);
    assert_eq!(
        text,
        "The test report could not be saved (no time was left to store a shorter report), so the zip has none."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1488_the_not_run_report_of_a_panic_is_stored_and_said_like_any_other() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let r = store::caught(
        async {
            if HEAD.len() == 40 {
                panic!("i1488: the report step fails");
            }
            report(TestReportStatus::Ran, None, vec![])
        },
        RUN,
        HEAD,
    )
    .await;
    let up = store::store(&env, r, HEAD, None).await;
    let Saved::Whole { pin } = &up.saved else {
        panic!("{:?}", up.saved);
    };
    let bytes = d.aws.get(&keys::test_report_key_t(RUN, env.turn)).unwrap();
    assert!(pin.matches_body(&bytes));
    let stored: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored.status, TestReportStatus::NotRun);
    assert_eq!(stored.reason.as_deref(), Some(REPORT_STEP_FAILED));
    let (status, text) = agentd::direct::report::progress::ended_text(stored.status, &up.saved);
    assert_eq!(status, TestReportStatus::NotRun);
    assert_eq!(text, "The clean-checkout test report could not be made.");
}

/// Review of issue 1488: redaction can make a reason longer than its bound after the cut (`token=abc` becomes `token=<redacted>`). The
/// report is cut to its bounds again after the redaction, so it is stored whole, within the bound and without the secret.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_reason_that_redaction_makes_longer_is_cut_again_and_stored_whole() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let reason = format!("{} token=abc", "x".repeat(990));
    assert_eq!(reason.chars().count(), 1_000);
    let r = report(TestReportStatus::NotRun, Some(&reason), vec![]);
    let up = store::store(&env, r, HEAD, None).await;
    let Saved::Whole { pin } = &up.saved else {
        panic!("the report is stored whole: {:?}", up.saved);
    };
    let bytes = d.aws.get(&keys::test_report_key_t(RUN, env.turn)).unwrap();
    assert!(pin.matches_body(&bytes));
    let stored: TestReport = serde_json::from_slice(&bytes).unwrap();
    stored.validate(RUN, HEAD).unwrap();
    let kept = stored.reason.unwrap();
    assert!(kept.chars().count() <= 1_000, "{}", kept.chars().count());
    assert!(!kept.contains("abc"), "{kept}");
}

/// Review of issue 1488: the whole report's third put is stored and its answer lost, the shorter report's put then meets a 412, and the
/// read-back of the object fails. Whose object it is is not known, so it is no conflict: the run's outcome stays, nothing is written over
/// the object, and the report counts as not saved (no record).
#[tokio::test(flavor = "multi_thread")]
async fn i1488_an_object_that_cannot_be_read_back_is_no_conflict() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let key = keys::test_report_key_t(RUN, env.turn);
    d.aws.fail_puts("test-report.json", 2);
    d.aws
        .fail_puts_after_store(&key, 1, direct_support::PutFailure::Status500);
    d.aws.heads_answer(500);
    let r = report(TestReportStatus::Ran, None, vec![step(3, "3 passed\n")]);
    let up = store::store(&env, r, HEAD, None).await;
    // TRIGGER PRESENT: three whole puts, then the shorter put that met the stored object, then its read-back.
    assert_eq!(d.aws.put_attempts(&key), 4);
    assert_eq!(d.aws.head_attempts(&key), 1);
    assert_eq!(up.conflict, None, "{:?}", up.saved);
    assert_eq!(
        up.saved,
        Saved::Not {
            why: store::WHY_NO_RECORD
        }
    );
    assert_eq!(
        d.aws.versions_of(&key).len(),
        1,
        "nothing was written over it"
    );
}

// ---- the paths of the store the round's coverage named (maintainers' message 1) ------------------------------------------------

/// The events `env` recorded whose payload names `kind` (`upload-conflict`); the rig's recorder is not flushed to the fake service.
fn recorded(env: &HookEnv, kind: &str) -> usize {
    env.rec
        .drain()
        .iter()
        .filter(|e| {
            serde_json::to_string(e)
                .unwrap()
                .contains(&format!("\"kind\":\"{kind}\""))
        })
        .count()
}

/// A report whose bytes `TestReport::bounded` cannot cut below the bound: its run id alone is over it, and no bound covers the run id.
fn over_the_bound_in_its_own_fields() -> TestReport {
    let mut r = report(TestReportStatus::NotRun, None, vec![]);
    r.run_id = "r".repeat(MAX_REPORT_BYTES + 1);
    r
}

/// The encoder cuts a report that is over the bound once more, and when even that leaves it over, refuses it: the bytes stored are never
/// over the bound.
#[test]
fn i1488_the_encoder_refuses_a_report_that_is_still_over_the_bound_after_the_second_cut() {
    assert_eq!(
        store::encode(over_the_bound_in_its_own_fields()).map(|(_, b)| b.len()),
        Err(store::WHY_OVER_BOUND)
    );
}

/// A report the encoder refuses is refused again without its outputs: nothing is put, the log says so for each, and the run says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_report_the_encoder_refuses_is_not_stored_and_says_it_was_over_the_bound() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let up = store::store(&env, over_the_bound_in_its_own_fields(), HEAD, None).await;
    assert_eq!(
        up.saved,
        Saved::Not {
            why: store::WHY_OVER_BOUND
        }
    );
    assert_eq!(up.conflict, None);
    assert_eq!(
        d.aws.put_attempts(&keys::test_report_key_t(RUN, env.turn)),
        0
    );
    let lines = d.log.lines();
    let refused = lines
        .iter()
        .filter(|l| *l == "direct report not uploaded: it is too large")
        .count();
    assert_eq!(
        refused, 2,
        "the whole report and the shorter one: {lines:?}"
    );
    let (status, text) =
        agentd::direct::report::progress::ended_text(TestReportStatus::NotRun, &up.saved);
    assert_eq!(status, TestReportStatus::NotRun);
    assert_eq!(
        text,
        "The test report could not be saved (it was over the 16 MiB bound), so the zip has none."
    );
}

/// A report that breaks its own bounds (here: it names another run) is checked before anything is written or put; the shorter report
/// breaks them the same way, so nothing is stored and the run says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_report_that_breaks_its_own_bounds_is_not_stored_and_says_so() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let mut r = report(TestReportStatus::Ran, None, vec![step(3, "3 passed\n")]);
    r.run_id = "01ANOTHERRUN0000000000000".into();
    let up = store::store(&env, r, HEAD, None).await;
    assert_eq!(
        up.saved,
        Saved::Not {
            why: store::WHY_BROKE_BOUNDS
        }
    );
    assert_eq!(
        d.aws.put_attempts(&keys::test_report_key_t(RUN, env.turn)),
        0
    );
    assert!(!env.agent_data.join("test-report.json").exists());
    let lines = d.log.lines();
    let broke = lines
        .iter()
        .filter(|l| {
            l.starts_with("direct report not uploaded: it breaks its own bounds (")
                && l.contains("runId differs from the run")
        })
        .count();
    assert_eq!(broke, 2, "the whole report and the shorter one: {lines:?}");
}

/// The key already holds the shorter report agentd stored before (an earlier try whose answer counted): after the whole report's three
/// puts fail, the shorter report's create-only put meets a 412 and the object there carries the shorter report's own checksum. It counts
/// as the shorter report, at the version that holds it, never as a conflict, and nothing is written over it.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_412_whose_object_is_the_shorter_report_counts_as_without_outputs() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let key = keys::test_report_key_t(RUN, env.turn);
    let r = || report(TestReportStatus::Ran, None, vec![step(3, "3 passed\n")]);
    d.aws.fail_puts("test-report.json", 3);
    let first = store::store(&env, r(), HEAD, None).await;
    assert!(
        matches!(first.saved, Saved::WithoutOutputs { .. }),
        "{:?}",
        first.saved
    );
    assert_eq!(d.aws.put_attempts(&key), 4);
    d.aws.fail_puts("test-report.json", 3);
    let up = store::store(&env, r(), HEAD, None).await;
    // TRIGGER PRESENT: three refused whole puts, then the shorter put that met the stored object, then its read-back.
    assert_eq!(d.aws.put_attempts(&key), 8);
    assert_eq!(d.aws.head_attempts(&key), 1);
    assert_eq!(up.conflict, None);
    let versions = d.aws.versions_of(&key);
    assert_eq!(versions.len(), 1, "nothing was written over it");
    let Saved::WithoutOutputs { pin, why } = &up.saved else {
        panic!("{:?}", up.saved);
    };
    assert_eq!(*why, store::WHY_REFUSED);
    assert!(pin.matches_body(&versions[0].1));
    assert_eq!(pin.version_id.as_deref(), Some(versions[0].0.as_str()));
    assert_eq!(recorded(&env, "upload-conflict"), 0);
}

/// A foreign object at the key that cannot be written over: the conflict is recorded once, the three tries of the replacement fail, the
/// foreign object stays, and the report counts as not stored, with the store's refusal as the reason.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_foreign_object_that_cannot_be_replaced_leaves_the_report_not_stored() {
    let d = Direct::start(Opts::default()).await;
    let env = env_of(&d, true).await;
    let key = keys::test_report_key_t(RUN, env.turn);
    let forged = b"{\"forged\":true}".to_vec();
    d.aws.put(&key, forged.clone());
    d.aws.fail_overwrites(&key, u32::MAX);
    let r = report(TestReportStatus::Ran, None, vec![step(3, "3 passed\n")]);
    let up = store::store(&env, r, HEAD, None).await;
    assert_eq!(up.conflict, Some(agentd::direct::TEST_REPORT_OBJECT));
    assert_eq!(
        up.saved,
        Saved::Not {
            why: store::WHY_REFUSED
        }
    );
    // The refused create-only put, then the replacement and its two more tries.
    assert_eq!(d.aws.put_attempts(&key), 4);
    assert_eq!(d.aws.get(&key), Some(forged));
    assert_eq!(recorded(&env, "upload-conflict"), 1);
    let lines = d.log.lines();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("direct report not replaced: ")),
        "{lines:?}"
    );
}
