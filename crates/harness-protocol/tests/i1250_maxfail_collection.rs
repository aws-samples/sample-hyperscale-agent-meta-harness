//! A pytest stop during collection under `-x` (issue 1250): with maxfail 1 a test module that cannot be imported stops pytest with exit 1, a
//! `stopping after 1 failures` border and a summary of errors only. The number stands in the output only, and an output can be the one of a run
//! that a test started, so the summary says neither a failed test nor a number of errors (issue 1543).
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole, banned_claim_word,
};

/// The end of the output of `python3 -m pytest -q -x` (pytest 9.1.1, exit 1) for two test modules that import a module the checkout
/// does not have, as printed.
const MAXFAIL_TAIL: &str = r#"tests/exact/test_enclosure.py:1: in <module>
    import mpmath
E   ModuleNotFoundError: No module named 'mpmath'
=========================== short test summary info ============================
ERROR tests/exact/test_enclosure.py
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.02s
"#;

fn failing_step(tail: &str) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::LifecycleLog,
        command: "python3 -m pytest -q -x".to_string(),
        exit_code: Some(1),
        timed_out: false,
        duration_ms: 1200,
        limit_s: None,
        counts: None,
        counts_from: None,
        output_tail: tail.to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".to_string(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-12-09T13:00:00Z".to_string()),
        duration_ms: 4_200,
        steps,
        summary: None,
    }
}

#[test]
fn i1250_the_summary_of_a_maxfail_stop_says_no_failed_test_and_no_number() {
    let s = report(vec![failing_step(MAXFAIL_TAIL)]).summary();
    assert_eq!(
        (s.collection_errors, s.counts, s.claim()),
        (None, None, None)
    );
    let sentence = s.sentence();
    assert_eq!(
        sentence,
        "`python3 -m pytest -q -x` exited 1 in a clean checkout; the runner's test counts could not be read."
    );
    assert_eq!(banned_claim_word(&sentence), None);
    assert_eq!(
        s.details,
        ["`python3 -m pytest -q -x`: exit 1, counts not read."]
    );
}
