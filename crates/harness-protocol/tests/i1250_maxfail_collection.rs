//! A pytest stop during collection under `-x` (issue 1250): with maxfail 1 a test module that cannot be imported stops pytest with exit 1, a
//! `stopping after 1 failures` border and a summary of errors only, and no `Interrupted: N errors during collection` line. The short
//! summary names the module (`ERROR <path>`, no `::`). The report reads it as a stop during collection, as it reads the `Interrupted:`
//! line, and never as a failed test; the `ERROR` line of a test (`<path>::<test>`) is an error of a test that ran.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole, banned_claim_word,
    collection_stop, collection_stop_line,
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

/// The same end with the `ERROR` line of a test, whose setup failed: an error of a test that ran.
const TEST_ERROR_TAIL: &str = r#"tests/test_setup.py:5: RuntimeError
=========================== short test summary info ============================
ERROR tests/test_setup.py::test_a - RuntimeError: no database
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.01s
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
fn i1250_a_maxfail_stop_on_a_module_is_a_stop_during_collection() {
    assert_eq!(collection_stop(MAXFAIL_TAIL), Some(1));
    // The ERROR line with the module's error after it.
    let with_message = MAXFAIL_TAIL.replace(
        "ERROR tests/exact/test_enclosure.py\n",
        "ERROR tests/exact/test_enclosure.py - ModuleNotFoundError: No module named 'mpmath'\n",
    );
    assert_eq!(collection_stop(&with_message), Some(1));
    // Two modules, two errors.
    let two = MAXFAIL_TAIL
        .replace(
            "ERROR tests/exact/test_enclosure.py\n",
            "ERROR tests/exact/test_enclosure.py\nERROR tests/exact/test_residual.py\n",
        )
        .replace("1 error in", "2 errors in");
    assert_eq!(collection_stop(&two), Some(2));
    // The `Interrupted:` line reads as before.
    assert_eq!(
        collection_stop_line("!!!!!!!! Interrupted: 2 errors during collection !!!!!!!!"),
        Some(2)
    );
}

#[test]
fn i1250_an_error_of_a_test_and_other_tails_are_no_stop_during_collection() {
    assert_eq!(collection_stop(TEST_ERROR_TAIL), None);
    for tail in [
        // The ERROR line of a test in place of the module's.
        MAXFAIL_TAIL.replace(
            "ERROR tests/exact/test_enclosure.py\n",
            "ERROR tests/exact/test_enclosure.py::test_enclosure\n",
        ),
        // More errors than ERROR lines of modules.
        MAXFAIL_TAIL.replace("1 error in", "2 errors in"),
        // Tests that ran beside the error.
        MAXFAIL_TAIL.replace("1 error in", "3 passed, 1 error in"),
        // No ERROR line.
        "E   ModuleNotFoundError: No module named 'fastapi'\n1 error in 0.05s\n".to_string(),
        // The ERROR line is not in front of the last summary line.
        format!("{MAXFAIL_TAIL}===== 3 passed in 0.50s =====\n"),
    ] {
        assert_eq!(collection_stop(&tail), None, "{tail}");
    }
}

#[test]
fn i1250_the_summary_of_a_maxfail_stop_says_that_pytest_stopped_while_collecting() {
    let s = report(vec![failing_step(MAXFAIL_TAIL)]).summary();
    assert_eq!(s.collection_errors, Some(1));
    assert_eq!(s.counts, None);
    assert_eq!(s.claim(), None);
    let sentence = s.sentence();
    assert_eq!(
        sentence,
        "`python3 -m pytest -q -x` exited 1 in a clean checkout; pytest stopped while collecting the tests, with 1 error during collection, so that command ran no test."
    );
    assert_eq!(banned_claim_word(&sentence), None);
    assert_eq!(
        s.details,
        [
            "`python3 -m pytest -q -x`: exit 1, stopped while collecting the tests (1 error during collection)."
        ]
    );
    // The error of a test that ran is no stop during collection.
    let test_error = report(vec![failing_step(TEST_ERROR_TAIL)]).summary();
    assert_eq!(test_error.collection_errors, None);
    assert!(
        !test_error.sentence().contains("stopped while collecting"),
        "{}",
        test_error.sentence()
    );
}

/// The end of the output of `python3 -m pytest -q -x -rN` (pytest 9.1.1, exit 1) for a test whose fixture printed `ERROR db` and failed:
/// no short test summary, so the printed line names no module.
const CAPTURED_ERROR_TAIL: &str = r#"tests/test_setup.py:6: RuntimeError
---------------------------- Captured stdout setup -----------------------------
ERROR db
!!!!!!!!!!!!!!!!!!!!!!!!!! stopping after 1 failures !!!!!!!!!!!!!!!!!!!!!!!!!!!
1 error in 0.01s
"#;

#[test]
fn i1250_an_error_line_outside_the_short_test_summary_is_no_stop_during_collection() {
    assert_eq!(collection_stop(CAPTURED_ERROR_TAIL), None);
    let s = report(vec![failing_step(CAPTURED_ERROR_TAIL)]).summary();
    assert_eq!(s.collection_errors, None);
    // A line that starts with `ERROR` above the short test summary of a stop during collection is no line of that summary.
    let printed = MAXFAIL_TAIL.replace(
        "E   ModuleNotFoundError: No module named 'mpmath'\n",
        "E   ModuleNotFoundError: No module named 'mpmath'\nERROR db\n",
    );
    assert_eq!(collection_stop(&printed), Some(1));
}
