//! The clean-checkout test report: the wire shapes, the summary a reader gets from the steps, the one
//! allowed wording, and the bounds run-session checks before it copies a worker's report into the evidence.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DirectEvidence, MAX_REPORT_BYTES, MAX_REPORT_COMMAND_CHARS, MAX_REPORT_REASON_CHARS,
    MAX_REPORT_STEPS, MAX_REPORT_TAIL_BYTES, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestReportSummary, TestStep, TestStepRole, banned_claim_word, plan_note_line,
    s3,
};
use serde_json::json;

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn step(
    role: TestStepRole,
    command: &str,
    exit: Option<i32>,
    counts: Option<(u32, u32, u32)>,
) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::Detected,
        command: command.to_string(),
        exit_code: exit,
        timed_out: exit.is_none(),
        duration_ms: 1200,
        limit_s: None,
        counts: counts.map(|(passed, failed, skipped)| TestCounts {
            passed,
            failed,
            skipped,
        }),
        counts_from: counts.map(|_| "pytest".to_string()),
        output_tail: "12 passed in 0.31s\n".to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn test_step(exit: i32, counts: Option<(u32, u32, u32)>) -> TestStep {
    step(
        TestStepRole::Test,
        "python3 -m pytest -q",
        Some(exit),
        counts,
    )
}

fn report(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.to_string(),
        head_sha: HEAD.to_string(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-10-16T21:00:00Z".to_string()),
        duration_ms: 4_200,
        steps,
        summary: None,
    }
}

// ---- the summary ------------------------------------------------------------------------------------------------------------

#[test]
fn one_green_test_step_gives_counts_and_the_claim() {
    let s = report(vec![test_step(0, Some((12, 0, 0)))]).summary();
    assert_eq!(s.status, TestReportStatus::Ran);
    assert_eq!(s.steps_run, 1);
    assert!(s.all_exit_zero);
    assert!(!s.setup_failed);
    assert_eq!(s.exit_code, Some(0));
    assert_eq!(
        s.counts,
        Some(TestCounts {
            passed: 12,
            failed: 0,
            skipped: 0
        })
    );
    assert_eq!(s.command.as_deref(), Some("python3 -m pytest -q"));
    assert_eq!(s.duration_ms, 4_200);
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 12 of 12")
    );
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 12 of 12."
    );
}

#[test]
fn skipped_tests_stay_out_of_n_and_are_named_apart() {
    let s = report(vec![test_step(0, Some((10, 0, 3)))]).summary();
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 10 of 10")
    );
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 10 of 10 (3 skipped)."
    );
}

#[test]
fn a_nonzero_exit_with_counts_gives_no_claim_and_says_what_the_runner_reported() {
    let s = report(vec![test_step(1, Some((18, 2, 0)))]).summary();
    assert!(!s.all_exit_zero);
    assert_eq!(s.exit_code, Some(1));
    assert_eq!(s.failed_command.as_deref(), Some("python3 -m pytest -q"));
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.sentence(),
        "`python3 -m pytest -q` exited 1 in a clean checkout; the runner reported 18 passed, 2 failed."
    );
}

#[test]
fn exit_zero_with_failures_in_the_counts_gives_no_claim() {
    let s = report(vec![test_step(0, Some((9, 1, 0)))]).summary();
    assert_eq!(s.claim(), None);
}

#[test]
fn exit_zero_without_counts_gives_no_claim_and_says_the_counts_could_not_be_read() {
    let s = report(vec![test_step(0, None)]).summary();
    assert!(s.all_exit_zero);
    assert_eq!(s.counts, None);
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.sentence(),
        "`python3 -m pytest -q` exited 0 in a clean checkout; the runner's test counts could not be read."
    );
}

#[test]
fn exit_zero_with_zero_tests_gives_no_claim() {
    let s = report(vec![test_step(0, Some((0, 0, 0)))]).summary();
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.sentence(),
        "`python3 -m pytest -q` exited 0 in a clean checkout and the runner reported 0 tests."
    );
}

#[test]
fn a_nonzero_exit_without_counts_names_the_exit_and_the_missing_counts() {
    let s = report(vec![test_step(2, None)]).summary();
    assert_eq!(
        s.sentence(),
        "`python3 -m pytest -q` exited 2 in a clean checkout; the runner's test counts could not be read."
    );
}

#[test]
fn a_failed_setup_step_blocks_the_claim_and_is_named() {
    let setup = step(TestStepRole::Setup, "npm ci", Some(1), None);
    let s = report(vec![setup]).summary();
    assert!(s.setup_failed);
    assert_eq!(s.failed_command.as_deref(), Some("npm ci"));
    assert_eq!(s.exit_code, Some(1));
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.sentence(),
        "Setup `npm ci` exited 1 in a clean checkout, so the test command did not run."
    );
}

#[test]
fn a_green_setup_and_a_green_test_step_give_the_claim_from_the_test_step_only() {
    let setup = step(TestStepRole::Setup, "npm ci", Some(0), None);
    let s = report(vec![
        setup,
        step(TestStepRole::Test, "npm test", Some(0), Some((7, 0, 0))),
    ])
    .summary();
    assert_eq!(s.steps_run, 2);
    assert_eq!(s.command.as_deref(), Some("npm test"));
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 7 of 7")
    );
}

/// A test step of `runner` that ran `command` and printed these counts.
fn runner_step(command: &str, runner: &str, counts: (u32, u32, u32)) -> TestStep {
    let mut s = step(TestStepRole::Test, command, Some(0), Some(counts));
    s.counts_from = Some(runner.to_string());
    s
}

fn counts(passed: u32, failed: u32, skipped: u32) -> Option<TestCounts> {
    Some(TestCounts {
        passed,
        failed,
        skipped,
    })
}

#[test]
fn counts_exist_only_when_every_test_step_has_them() {
    let one_missing = report(vec![test_step(0, Some((3, 0, 0))), test_step(0, None)]).summary();
    assert_eq!(one_missing.counts, None);
    assert_eq!(one_missing.claim(), None);
    let setup_only = report(vec![step(TestStepRole::Setup, "npm ci", Some(0), None)]).summary();
    assert_eq!(setup_only.counts, None);
    assert_eq!(setup_only.claim(), None);
    let no_steps = report(vec![]).summary();
    assert_eq!(no_steps.counts, None);
    assert_eq!(no_steps.claim(), None);
    assert_eq!(no_steps.steps_run, 0);
}

/// The clean-account run of a stranger: the lifecycle log named two commands over one suite of 13 tests, and the card said "26 of 26".
#[test]
fn two_commands_over_the_same_tests_are_not_added_twice() {
    let s = report(vec![
        runner_step(
            "python3 -m unittest -v test_slugify",
            "unittest",
            (13, 0, 0),
        ),
        runner_step(
            "python3 -m unittest discover -s . -p 'test_*.py'",
            "unittest",
            (13, 0, 0),
        ),
    ])
    .summary();
    assert_eq!(s.counts, counts(13, 0, 0));
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 13 of 13")
    );
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 13 of 13."
    );
}

#[test]
fn two_steps_of_one_runner_give_the_larger_counts_never_more_than_either() {
    // A command that selects part of a suite adds nothing to the command that runs all of it.
    let whole_then_part = report(vec![
        runner_step("python3 -m pytest -q", "pytest", (13, 0, 0)),
        runner_step("python3 -m pytest -q tests/unit", "pytest", (3, 0, 0)),
    ])
    .summary();
    assert_eq!(whole_then_part.counts, counts(13, 0, 0));
    let part_then_whole = report(vec![
        runner_step("python3 -m pytest -q tests/unit", "pytest", (3, 0, 0)),
        runner_step("python3 -m pytest -q", "pytest", (13, 0, 0)),
    ])
    .summary();
    assert_eq!(part_then_whole.counts, counts(13, 0, 0));
    // The failures of the part are failures of the whole: they are not counted twice either.
    let mut failing = report(vec![
        runner_step("python3 -m pytest -q", "pytest", (11, 2, 1)),
        runner_step("python3 -m pytest -q tests/unit", "pytest", (1, 2, 0)),
    ]);
    for s in &mut failing.steps {
        s.exit_code = Some(1);
    }
    let failing = failing.summary();
    assert_eq!(failing.counts, counts(11, 2, 1));
    assert_eq!(failing.claim(), None);
    assert_eq!(
        failing.sentence(),
        "2 of 2 test commands failed in a clean checkout. The first, `python3 -m pytest -q`, exited 1; the runner reported 11 passed, 2 failed for it."
    );
}

#[test]
fn different_runners_are_different_suites_and_add_up() {
    let s = report(vec![
        runner_step("cargo test", "cargo", (120, 0, 0)),
        runner_step("python3 -m pytest -q", "pytest", (40, 0, 3)),
    ])
    .summary();
    assert_eq!(s.counts, counts(160, 0, 3));
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 160 of 160 (3 skipped)."
    );
    // Two commands of each runner, as the lifecycle log of a run in a repository with a backend and a frontend would name them.
    let four = report(vec![
        runner_step("cargo test", "cargo", (120, 0, 0)),
        runner_step("cargo test -p core", "cargo", (30, 0, 0)),
        runner_step("npm test", "jest", (40, 0, 0)),
        runner_step("npm test -- --runInBand", "jest", (40, 0, 0)),
    ])
    .summary();
    assert_eq!(four.counts, counts(160, 0, 0));
}

#[test]
fn two_runners_that_report_the_same_counts_ran_the_same_tests() {
    // pytest runs the tests of a unittest suite: the same 13 tests under two runner names are 13 tests.
    let s = report(vec![
        runner_step("python3 -m unittest -v", "unittest", (13, 0, 0)),
        runner_step("python3 -m pytest -q", "pytest", (13, 0, 0)),
    ])
    .summary();
    assert_eq!(s.counts, counts(13, 0, 0));
    // The same counts with a different skip count are not the same tests.
    let s = report(vec![
        runner_step("cargo test", "cargo", (13, 0, 0)),
        runner_step("python3 -m pytest -q", "pytest", (13, 0, 1)),
    ])
    .summary();
    assert_eq!(s.counts, counts(26, 0, 1));
}

#[test]
fn steps_without_a_runner_name_form_one_group_and_the_order_does_not_matter() {
    let mut a = runner_step("make test", "x", (5, 0, 0));
    a.counts_from = None;
    let mut b = runner_step("make check", "x", (8, 0, 0));
    b.counts_from = None;
    let c = runner_step("go test ./...", "go", (4, 0, 0));
    let forward = report(vec![a.clone(), b.clone(), c.clone()]).summary();
    let backward = report(vec![c, b, a]).summary();
    assert_eq!(forward.counts, counts(12, 0, 0));
    assert_eq!(forward.counts, backward.counts);
}

/// Whatever the steps are, the counts are never more than all the steps added and never less than the largest step: a count never exceeds the tests that exist.
#[test]
fn the_counts_stay_between_the_largest_step_and_the_sum_of_the_steps() {
    let runners = ["pytest", "unittest", "cargo", "jest"];
    let mut seed = 7_u32;
    let mut next = move |m: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % m
    };
    for _ in 0..200 {
        let n = 1 + next(5) as usize;
        let steps: Vec<TestStep> = (0..n)
            .map(|i| {
                runner_step(
                    &format!("cmd {i}"),
                    runners[next(4) as usize],
                    (next(30), next(3), next(4)),
                )
            })
            .collect();
        let got = report(steps.clone()).summary().counts.unwrap();
        let pass = |f: fn(&TestCounts) -> u32| -> (u32, u32) {
            let all: Vec<u32> = steps.iter().map(|s| f(&s.counts.unwrap())).collect();
            (*all.iter().max().unwrap(), all.iter().sum())
        };
        for (value, (low, high)) in [
            (got.passed, pass(|c| c.passed)),
            (got.failed, pass(|c| c.failed)),
            (got.skipped, pass(|c| c.skipped)),
        ] {
            assert!(
                (low..=high).contains(&value),
                "{value} outside {low}..={high}"
            );
        }
    }
}

#[test]
fn a_step_stopped_at_the_time_limit_blocks_the_claim() {
    let mut r = report(vec![
        test_step(0, Some((3, 0, 0))),
        step(TestStepRole::Test, "sleep 600", None, None),
    ]);
    r.status = TestReportStatus::TimedOut;
    let s = r.summary();
    assert!(!s.all_exit_zero);
    assert_eq!(s.steps_run, 1);
    assert_eq!(s.failed_command.as_deref(), Some("sleep 600"));
    assert_eq!(s.claim(), None);
    assert_eq!(
        s.sentence(),
        // Review of issue 1296, finding 3: the finished command is named beside the stop.
        "`sleep 600` timed out after 1 s; the commands that finished are listed in the report. Commands that finished: `python3 -m pytest -q` ended with exit 0 and 3 of 3 passed."
    );
}

#[test]
fn a_report_that_made_no_attempt_says_why_in_one_sentence() {
    let none = TestReport::without_steps(
        RUN,
        HEAD,
        TestReportStatus::NoCommand,
        Some("no test command found".into()),
    )
    .summary();
    assert_eq!(none.claim(), None);
    assert_eq!(
        none.sentence(),
        "No test command was found, so no clean-checkout test report was made."
    );
    let not_run = TestReport::without_steps(
        RUN,
        HEAD,
        TestReportStatus::NotRun,
        Some("the checkout failed".into()),
    )
    .summary();
    assert_eq!(not_run.reason.as_deref(), Some("the checkout failed"));
    assert_eq!(
        not_run.sentence(),
        "The clean-checkout test report was not made: the checkout failed."
    );
    assert_eq!(
        TestReportSummary::off().sentence(),
        "The clean-checkout test report was switched off for this run."
    );
    assert_eq!(TestReportSummary::off().status, TestReportStatus::Off);
    assert_eq!(TestReportSummary::off().claim(), None);
}

#[test]
fn the_summary_is_pure_and_ignores_a_summary_the_worker_wrote() {
    let honest = report(vec![test_step(1, Some((1, 1, 0)))]);
    let mut lying = honest.clone();
    lying.summary = Some(report(vec![test_step(0, Some((99, 0, 0)))]).summary());
    assert_eq!(lying.summary(), honest.summary());
    assert_eq!(honest.summary().claim(), None);
}

#[test]
fn no_sentence_uses_a_word_the_product_may_not_claim() {
    let cases = vec![
        report(vec![test_step(0, Some((12, 0, 0)))]),
        report(vec![test_step(0, Some((12, 0, 4)))]),
        report(vec![test_step(1, Some((18, 2, 0)))]),
        report(vec![test_step(0, None)]),
        report(vec![test_step(0, Some((0, 0, 0)))]),
        report(vec![step(TestStepRole::Setup, "npm ci", Some(1), None)]),
        report(vec![step(TestStepRole::Test, "sleep 600", None, None)]),
        TestReport::without_steps(RUN, HEAD, TestReportStatus::NoCommand, None),
        TestReport::without_steps(
            RUN,
            HEAD,
            TestReportStatus::NotRun,
            Some("the checkout failed".into()),
        ),
    ];
    for c in cases {
        let s = c.summary();
        let text = format!("{} {}", s.sentence(), s.claim().unwrap_or_default());
        assert_eq!(banned_claim_word(&text), None, "{text}");
    }
    assert_eq!(
        banned_claim_word(&TestReportSummary::off().sentence()),
        None
    );
}

#[test]
fn a_command_with_backticks_cannot_break_out_of_the_sentence() {
    let s = report(vec![step(TestStepRole::Test, "echo `date`", Some(3), None)]).summary();
    assert!(!s.sentence().contains("`date`"), "{}", s.sentence());
    assert!(
        s.sentence().starts_with("`echo 'date'` exited 3"),
        "{}",
        s.sentence()
    );
}

// ---- the wire ---------------------------------------------------------------------------------------------------------------

#[test]
fn the_report_round_trips_and_leaves_unset_members_out() {
    let r = report(vec![test_step(0, Some((12, 0, 0)))]);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["status"], "ran");
    assert_eq!(v["steps"][0]["role"], "test");
    assert_eq!(v["steps"][0]["source"], "detected");
    assert_eq!(v["steps"][0]["countsFrom"], "pytest");
    assert_eq!(
        v["steps"][0]["counts"],
        json!({"passed": 12, "failed": 0, "skipped": 0})
    );
    assert!(v.get("summary").is_none(), "{v}");
    assert!(v.get("reason").is_none());
    assert!(v["steps"][0].get("timedOut").is_none());
    assert!(v["steps"][0].get("logged").is_none());
    assert_eq!(serde_json::from_value::<TestReport>(v).unwrap(), r);
}

#[test]
fn a_reader_ignores_an_unknown_member() {
    let mut v = serde_json::to_value(report(vec![test_step(0, Some((1, 0, 0)))])).unwrap();
    v["somethingNew"] = json!(1);
    v["steps"][0]["alsoNew"] = json!("x");
    assert!(serde_json::from_value::<TestReport>(v).is_ok());
}

#[test]
fn the_evidence_member_is_left_out_when_unset_and_round_trips_when_set() {
    let base = json!({
        "outcome": "reported_done",
        "label": "Cline reported done",
        "modelId": "us.anthropic.claude-sonnet-5-5",
        "rules": [],
        "headSource": "final"
    });
    let plain: DirectEvidence = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(plain.test_report, None);
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("testReport")
            .is_none()
    );
    let mut with = plain.clone();
    with.test_report = Some(report(vec![test_step(0, Some((12, 0, 0)))]).summary());
    let v = serde_json::to_value(&with).unwrap();
    assert_eq!(v["testReport"]["counts"]["passed"], 12);
    assert_eq!(serde_json::from_value::<DirectEvidence>(v).unwrap(), with);
}

#[test]
fn the_request_member_is_sent_only_when_it_switches_the_report_off() {
    let base = json!({
        "prompt": "Add a function.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
        "rules": []
    });
    let on: StartDirectRunRequest = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(on.report_tests, None);
    assert!(
        serde_json::to_value(&on)
            .unwrap()
            .get("reportTests")
            .is_none()
    );
    let mut off_v = base.clone();
    off_v["reportTests"] = json!(false);
    let off: StartDirectRunRequest = serde_json::from_value(off_v.clone()).unwrap();
    assert_eq!(off.report_tests, Some(false));
    assert_eq!(serde_json::to_value(&off).unwrap(), off_v);
    // Requests stay strict: a member nobody defined is still refused.
    let mut bad = base;
    bad["reportTest"] = json!(false);
    assert!(serde_json::from_value::<StartDirectRunRequest>(bad).is_err());
}

#[test]
fn the_object_keys_are_the_worker_prefix_and_the_evidence_prefix() {
    assert_eq!(
        s3::test_report_key(RUN),
        format!("runs/{RUN}/agents/direct/turns/1/test-report.json")
    );
    assert_eq!(
        s3::evidence_test_report_key(RUN),
        format!("runs/{RUN}/evidence/test-report.json")
    );
}

// ---- validate and bounded -----------------------------------------------------------------------------------------------------

#[test]
fn a_report_about_this_run_and_head_within_bounds_is_valid() {
    assert_eq!(
        report(vec![test_step(0, Some((12, 0, 0)))]).validate(RUN, HEAD),
        Ok(())
    );
    let none = TestReport::without_steps(RUN, HEAD, TestReportStatus::NoCommand, None);
    assert_eq!(none.validate(RUN, HEAD), Ok(()));
}

#[test]
fn a_report_about_another_run_or_head_or_version_is_refused() {
    let r = report(vec![test_step(0, Some((1, 0, 0)))]);
    assert!(
        r.validate("01M4XOTHERRUN000000000001", HEAD)
            .unwrap_err()
            .contains("run")
    );
    assert!(
        r.validate(RUN, &"f".repeat(40))
            .unwrap_err()
            .contains("head")
    );
    let mut v2 = r;
    v2.schema_version = 2;
    assert!(
        v2.validate(RUN, HEAD)
            .unwrap_err()
            .contains("schemaVersion")
    );
}

#[test]
fn too_many_steps_a_long_tail_a_long_command_or_a_big_report_is_refused() {
    let many = report(
        (0..=MAX_REPORT_STEPS)
            .map(|_| test_step(0, Some((1, 0, 0))))
            .collect(),
    );
    assert!(many.validate(RUN, HEAD).unwrap_err().contains("steps"));
    let mut tail = report(vec![test_step(0, Some((1, 0, 0)))]);
    tail.steps[0].output_tail = "x".repeat(MAX_REPORT_TAIL_BYTES + 1);
    assert!(tail.validate(RUN, HEAD).unwrap_err().contains("outputTail"));
    let mut cmd = report(vec![test_step(0, Some((1, 0, 0)))]);
    cmd.steps[0].command = "c".repeat(MAX_REPORT_COMMAND_CHARS + 1);
    assert!(cmd.validate(RUN, HEAD).unwrap_err().contains("command"));
    let mut reason = TestReport::without_steps(
        RUN,
        HEAD,
        TestReportStatus::NotRun,
        Some("r".repeat(MAX_REPORT_REASON_CHARS + 1)),
    );
    assert!(reason.validate(RUN, HEAD).unwrap_err().contains("reason"));
    reason.reason = Some("r".repeat(MAX_REPORT_REASON_CHARS));
    assert_eq!(reason.validate(RUN, HEAD), Ok(()));
}

#[test]
fn a_control_character_in_a_command_or_a_reason_is_refused_but_newlines_in_the_tail_are_not() {
    let mut r = report(vec![test_step(0, Some((1, 0, 0)))]);
    r.steps[0].output_tail = "line one\nline two\ttabbed\n".into();
    assert_eq!(r.validate(RUN, HEAD), Ok(()));
    r.steps[0].command = "pytest\u{7}".into();
    assert!(r.validate(RUN, HEAD).unwrap_err().contains("control"));
    let mut tail = report(vec![test_step(0, Some((1, 0, 0)))]);
    tail.steps[0].output_tail = "bell \u{7} here".into();
    assert!(tail.validate(RUN, HEAD).unwrap_err().contains("control"));
}

#[test]
fn a_worker_cannot_write_the_off_status_and_the_status_must_fit_the_steps() {
    let off = TestReport::without_steps(RUN, HEAD, TestReportStatus::Off, None);
    assert!(off.validate(RUN, HEAD).unwrap_err().contains("off"));
    let mut none_with_steps = report(vec![test_step(0, Some((1, 0, 0)))]);
    none_with_steps.status = TestReportStatus::NoCommand;
    assert!(
        none_with_steps
            .validate(RUN, HEAD)
            .unwrap_err()
            .contains("status")
    );
    let ran_without_steps = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    assert!(
        ran_without_steps
            .validate(RUN, HEAD)
            .unwrap_err()
            .contains("status")
    );
}

#[test]
fn a_step_cannot_be_both_timed_out_and_have_an_exit_code() {
    let mut r = report(vec![test_step(0, Some((1, 0, 0)))]);
    r.steps[0].timed_out = true;
    assert!(r.validate(RUN, HEAD).unwrap_err().contains("timedOut"));
}

#[test]
fn bounded_cuts_the_report_to_its_limits_and_the_result_is_valid() {
    let mut r = report(
        (0..MAX_REPORT_STEPS + 8)
            .map(|_| test_step(0, Some((1, 0, 0))))
            .collect(),
    );
    r.steps[0].command = format!("{}é", "c".repeat(MAX_REPORT_COMMAND_CHARS + 50));
    r.steps[1].output_tail = format!(
        "{}é\n{}",
        "a".repeat(MAX_REPORT_TAIL_BYTES + 5000),
        "tail end"
    );
    r.steps[2].command = "pytest\u{7} -q".into();
    r.reason = Some("r".repeat(MAX_REPORT_REASON_CHARS + 600));
    let b = r.bounded();
    assert_eq!(b.steps.len(), MAX_REPORT_STEPS);
    assert_eq!(b.steps[0].command.chars().count(), MAX_REPORT_COMMAND_CHARS);
    assert!(b.steps[1].output_tail.len() <= MAX_REPORT_TAIL_BYTES);
    assert!(
        b.steps[1].output_tail.ends_with("tail end"),
        "the end of the output is kept"
    );
    assert!(b.steps[1].output_truncated);
    assert_eq!(b.steps[2].command, "pytest -q");
    assert_eq!(
        b.reason.as_ref().unwrap().chars().count(),
        MAX_REPORT_REASON_CHARS
    );
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
}

// ---- the byte limit is enforced by `bounded`, not only checked by `validate` ----------------------------

/// The bytes of output of a step of [`escape_heavy`]: more than the default tail, so that the most steps together are over the byte limit.
const HEAVY_TAIL: usize = 400 * 1024;

/// A report within every field limit that, serialized, is over `MAX_REPORT_BYTES`: the most steps, each with output that is all newlines,
/// quotes and backslashes, each of which JSON writes in two bytes.
fn escape_heavy(steps: usize) -> TestReport {
    report(
        (0..steps)
            .map(|i| {
                let mut s = step(
                    TestStepRole::Test,
                    &format!("python3 -m pytest -q part{i}"),
                    Some(0),
                    Some((3, 0, 0)),
                );
                let end = format!("END{i}");
                let body = "\n\"\\".repeat((HEAVY_TAIL - end.len()) / 3);
                s.output_tail = format!("{body}{end}");
                s
            })
            .collect(),
    )
}

#[test]
fn a_report_within_every_field_limit_can_still_be_over_the_byte_limit() {
    // TRIGGER PRESENT: the input is the case the review found, so the test fails if the helper stops building it.
    let r = escape_heavy(MAX_REPORT_STEPS);
    assert!(
        r.steps
            .iter()
            .all(|s| s.output_tail.len() <= MAX_REPORT_TAIL_BYTES)
    );
    assert!(serde_json::to_vec(&r).unwrap().len() > MAX_REPORT_BYTES);
    assert!(r.validate(RUN, HEAD).unwrap_err().contains("larger than"));
}

#[test]
fn bounded_enforces_the_byte_limit_so_validate_passes_on_its_output() {
    let before = escape_heavy(MAX_REPORT_STEPS);
    let b = before.clone().bounded();
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
    assert!(serde_json::to_vec(&b).unwrap().len() <= MAX_REPORT_BYTES);
    // The steps, their commands and their counts survive; only the outputs got shorter, the end of each is the part kept, and a step that
    // lost output says so.
    assert_eq!(b.steps.len(), MAX_REPORT_STEPS);
    let mut cut = 0;
    for (i, s) in b.steps.iter().enumerate() {
        assert_eq!(s.command, format!("python3 -m pytest -q part{i}"));
        assert_eq!(
            s.counts,
            Some(TestCounts {
                passed: 3,
                failed: 0,
                skipped: 0
            })
        );
        assert!(
            s.output_tail.ends_with(&format!("END{i}")),
            "step {i}: the end of the output is the part kept"
        );
        if s.output_tail.len() < before.steps[i].output_tail.len() {
            cut += 1;
            assert!(
                s.output_truncated,
                "step {i} lost output and did not say so"
            );
        } else {
            assert!(
                !s.output_truncated,
                "step {i} kept its output and says it was cut"
            );
        }
    }
    assert!(
        cut > 0,
        "nothing was cut, yet the report was over the limit"
    );
    // The last step, the test run, keeps more than the first one: the earliest of equal tails is cut first.
    assert!(b.steps[MAX_REPORT_STEPS - 1].output_tail.len() >= b.steps[0].output_tail.len());
}

#[test]
fn bounded_leaves_a_report_that_fits_exactly_as_it_was() {
    let r = escape_heavy(2);
    let b = r.clone().bounded();
    assert_eq!(b.steps, r.steps, "two steps are well inside the limit");
    assert!(b.steps.iter().all(|s| !s.output_truncated));
}

// ---- a step that was not run is not a failure ---------------------------------------------------------------
//
// agentd marks a command it did not run, or whose result its environment decided (a command that needs a container runtime the session does
// not have), with `countsFrom` "not run" and `NOT RUN: <reason>` at the start of the output. It is neither a pass nor a failure: it keeps the
// claim away, and it is not red.

fn not_run_step(role: TestStepRole, command: &str, reason: &str) -> TestStep {
    TestStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: None,
        timed_out: false,
        duration_ms: 0,
        limit_s: None,
        counts: None,
        counts_from: Some("not run".to_string()),
        output_tail: format!("NOT RUN: {reason}"),
        output_truncated: false,
        logged: None,
    }
}

#[test]
fn a_command_that_was_not_run_is_not_a_failing_command_and_not_a_pass() {
    let r = report(vec![
        not_run_step(
            TestStepRole::Test,
            "docker compose up",
            "the session has no container runtime",
        ),
        test_step(0, Some((12, 0, 0))),
    ]);
    let s = r.summary();
    assert_eq!(s.failed_command, None, "{s:?}");
    assert_eq!(s.exit_code, Some(0));
    assert!(!s.setup_failed);
    assert_eq!(s.steps_run, 1, "only the command that ran counts as run");
    assert_eq!(
        s.claim(),
        None,
        "a command did not run, so the tests are not all shown to pass"
    );
    assert_eq!(
        s.sentence(),
        "NOT RUN: `docker compose up` (the session has no container runtime)."
    );
    assert_eq!(banned_claim_word(&s.sentence()), None);
}

#[test]
fn a_report_of_only_commands_not_run_says_so_and_is_not_red() {
    let r = report(vec![not_run_step(
        TestStepRole::Test,
        "./mvnw verify",
        "the session has no container runtime",
    )]);
    let s = r.summary();
    assert_eq!(s.steps_run, 0);
    assert_eq!(s.exit_code, None);
    assert_eq!(s.failed_command, None);
    assert!(!s.all_exit_zero);
    assert_eq!(
        s.sentence(),
        "NOT RUN: `./mvnw verify` (the session has no container runtime)."
    );
}

#[test]
fn a_real_failure_beside_a_command_not_run_is_still_red() {
    let r = report(vec![
        not_run_step(
            TestStepRole::Test,
            "docker compose up",
            "the session has no container runtime",
        ),
        test_step(1, Some((10, 2, 0))),
    ]);
    let s = r.summary();
    assert_eq!(s.exit_code, Some(1));
    assert_eq!(s.failed_command.as_deref(), Some("python3 -m pytest -q"));
    assert!(s.sentence().contains("exited 1"), "{}", s.sentence());
}

#[test]
fn a_setup_not_run_does_not_stop_the_tests_from_counting() {
    let r = report(vec![
        not_run_step(
            TestStepRole::Setup,
            "docker compose pull",
            "the session has no container runtime",
        ),
        test_step(0, Some((4, 0, 0))),
    ]);
    let s = r.summary();
    assert!(!s.setup_failed, "{s:?}");
    assert_eq!(s.failed_command, None);
}

#[test]
fn the_output_of_a_command_cannot_make_its_step_not_run() {
    // The words in the output are the repository's; the marker is `countsFrom`, which only agentd sets.
    let mut s = test_step(1, Some((0, 1, 0)));
    s.output_tail = "NOT RUN: the session has no container runtime".to_string();
    let sum = report(vec![s]).summary();
    assert_eq!(sum.exit_code, Some(1));
    assert!(sum.failed_command.is_some());
    assert!(sum.sentence().contains("exited 1"), "{}", sum.sentence());
}

#[test]
fn a_report_with_commands_not_run_passes_its_own_bounds() {
    let r = report(vec![
        not_run_step(
            TestStepRole::Test,
            "docker compose up",
            "the session has no container runtime",
        ),
        test_step(0, Some((12, 0, 0))),
    ]);
    assert_eq!(r.clone().bounded().validate(RUN, HEAD), Ok(()));
}

// ---- the note on a command stopped at its limit --------------------------------------------------------------------------------
//
// EVIDENCE.md says which command was stopped, at which limit, and which settings change that limit. The sentence stays what it was (`ham` adds its own
// advice to it, and the same words would show twice), so the note is a second text that the packager adds.

const LIMIT_NOTE: &str = "`cargo test` was stopped at the limit of 300 s. The limit for one command is the client setting `run.report_command_minutes` (`ham config set run.report_command_minutes <minutes>`). When a run sets none, the stage's own limit applies; the stage variable `AGENTD_REPORT_STEP_S` sets it.";

fn timed_out_report(command: &str, limit_s: Option<u32>) -> TestReport {
    let mut stopped = step(TestStepRole::Test, command, None, None);
    stopped.limit_s = limit_s;
    let mut r = report(vec![stopped]);
    r.status = TestReportStatus::TimedOut;
    r.reason = Some("a command was stopped at the report time limit".to_string());
    r
}

#[test]
fn a_stopped_command_gets_a_note_with_its_limit_and_the_names_of_the_settings() {
    let s = timed_out_report("cargo test", Some(300)).summary();
    assert_eq!(s.limit_note().as_deref(), Some(LIMIT_NOTE));
    assert_eq!(banned_claim_word(LIMIT_NOTE), None);
}

#[test]
fn the_note_names_the_limit_the_command_was_given_and_quotes_the_command() {
    let s = timed_out_report("sleep 600 && echo `date`", Some(60)).summary();
    let note = s.limit_note().unwrap();
    assert!(
        note.starts_with("`sleep 600 && echo 'date'` was stopped at the limit of 60 s. "),
        "{note}"
    );
    // A report an older worker wrote has no limit: the time the command ran stands in, as in the sentence.
    let older = timed_out_report("cargo test", None).summary();
    assert!(
        older
            .limit_note()
            .unwrap()
            .starts_with("`cargo test` was stopped at the limit of 1 s. "),
        "{:?}",
        older.limit_note()
    );
}

#[test]
fn there_is_no_note_when_no_command_was_stopped_at_its_limit() {
    assert_eq!(
        report(vec![test_step(0, Some((12, 0, 0)))])
            .summary()
            .limit_note(),
        None
    );
    assert_eq!(
        report(vec![test_step(1, Some((18, 2, 0)))])
            .summary()
            .limit_note(),
        None
    );
    // The whole report's time ran out between two commands: no command was stopped, and the per-command setting is not the cause.
    let mut r = report(vec![test_step(0, Some((3, 0, 0)))]);
    r.status = TestReportStatus::TimedOut;
    assert_eq!(r.summary().limit_note(), None);
    assert_eq!(TestReportSummary::off().limit_note(), None);
}

#[test]
fn the_sentence_does_not_carry_the_note_because_ham_adds_its_own_advice_to_it() {
    let s = timed_out_report("cargo test", Some(300)).summary();
    let sentence = s.sentence();
    assert_eq!(
        sentence,
        "`cargo test` timed out after 300 s; the commands that finished are listed in the report."
    );
    assert!(
        !sentence.contains("run.report_command_minutes"),
        "{sentence}"
    );
    assert!(!sentence.contains("AGENTD_REPORT_STEP_S"), "{sentence}");
}

// ---- how the command was chosen ------------------------------------------------------------------------------------------------
//
// When the repository names no test command, the harness reads the manifests at the tree root and picks one. For a Cargo workspace that is
// `cargo test`, which runs every member and can fill the disk or run past its limit. agentd puts one line at the head of the output of that step
// (after the NOT RUN line, when there is one); the summary turns it into a note that EVIDENCE.md prints, and only for a step of that kind.

const NOTE_LINE: &str = "PLAN NOTE: cargo workspace, 14 members";
const PLAN_NOTE: &str = "The repository names no test command, so the harness chose `cargo test` from the manifest (Cargo.toml). It runs the tests of the whole workspace, 14 members. A `.ham/test-command` file in the repository names a narrower command.";

fn cargo_step(source: TestCommandSource, exit: Option<i32>, tail: &str) -> TestStep {
    let mut s = step(TestStepRole::Test, "cargo test", exit, None);
    s.source = source;
    s.output_tail = tail.to_string();
    s
}

#[test]
fn the_line_agentd_writes_has_one_fixed_shape() {
    assert_eq!(plan_note_line(14), NOTE_LINE);
    assert_eq!(plan_note_line(2), "PLAN NOTE: cargo workspace, 2 members");
}

#[test]
fn only_a_cargo_test_step_chosen_from_the_manifest_carries_the_note() {
    let tail = format!("{NOTE_LINE}\nrunning 3 tests\n");
    let ok = cargo_step(TestCommandSource::Detected, Some(0), &tail);
    assert_eq!(ok.plan_note_members(), Some(14));
    // After the NOT RUN line agentd wrote for a step it marked as not run.
    let mut not_run = cargo_step(
        TestCommandSource::Detected,
        Some(127),
        &format!("NOT RUN: cargo is not installed here\n{NOTE_LINE}\nsh: 1: cargo: not found\n"),
    );
    not_run.counts_from = Some("not run".to_string());
    assert_eq!(not_run.plan_note_members(), Some(14));
    // A command the repository named, another command, a setup step and a line anywhere else say nothing.
    assert_eq!(
        cargo_step(TestCommandSource::TestCommandFile, Some(0), &tail).plan_note_members(),
        None
    );
    assert_eq!(
        cargo_step(TestCommandSource::LifecycleLog, Some(0), &tail).plan_note_members(),
        None
    );
    let mut other = cargo_step(TestCommandSource::Detected, Some(0), &tail);
    other.command = "cargo test --workspace".to_string();
    assert_eq!(other.plan_note_members(), None);
    let mut setup = cargo_step(TestCommandSource::Detected, Some(0), &tail);
    setup.role = TestStepRole::Setup;
    assert_eq!(setup.plan_note_members(), None);
    for later in [
        format!("compiling\n{NOTE_LINE}\n"),
        format!("\n{NOTE_LINE}\n"),
        format!("NOT RUN: x\ny\n{NOTE_LINE}\n"),
    ] {
        let s = cargo_step(TestCommandSource::Detected, Some(0), &later);
        assert_eq!(s.plan_note_members(), None, "{later:?}");
    }
    // A step that merely begins with the words "NOT RUN:" in its own output is not one agentd marked.
    let forged = cargo_step(
        TestCommandSource::Detected,
        Some(1),
        &format!("NOT RUN: forged\n{NOTE_LINE}\n"),
    );
    assert_eq!(forged.plan_note_members(), None);
}

#[test]
fn the_count_must_be_a_plain_number_of_at_least_two() {
    for bad in [
        "PLAN NOTE: cargo workspace, 1 members",
        "PLAN NOTE: cargo workspace, 0 members",
        "PLAN NOTE: cargo workspace, -3 members",
        "PLAN NOTE: cargo workspace, 14 members and more",
        "PLAN NOTE: cargo workspace, fourteen members",
        "PLAN NOTE: cargo workspace, 99999999999 members",
        "PLAN NOTE: cargo workspace,  14 members",
        "plan note: cargo workspace, 14 members",
        "PLAN NOTE: cargo workspace, 14 member",
    ] {
        let s = cargo_step(TestCommandSource::Detected, Some(0), &format!("{bad}\n"));
        assert_eq!(s.plan_note_members(), None, "{bad}");
    }
    let s = cargo_step(
        TestCommandSource::Detected,
        Some(0),
        "PLAN NOTE: cargo workspace, 2 members",
    );
    assert_eq!(
        s.plan_note_members(),
        Some(2),
        "the line may be the whole tail"
    );
}

#[test]
fn the_summary_carries_the_note_and_the_sentence_stays_what_it_was() {
    let plain = report(vec![cargo_step(
        TestCommandSource::Detected,
        Some(1),
        "boom\n",
    )])
    .summary();
    let noted = report(vec![cargo_step(
        TestCommandSource::Detected,
        Some(1),
        &format!("{NOTE_LINE}\nboom\n"),
    )])
    .summary();
    assert_eq!(plain.plan_note(), None);
    assert_eq!(noted.plan_note(), Some(PLAN_NOTE));
    assert_eq!(noted.sentence(), plain.sentence());
    assert_eq!(
        noted.sentence(),
        "`cargo test` exited 1 in a clean checkout; the runner's test counts could not be read."
    );
    assert_eq!(banned_claim_word(PLAN_NOTE), None);
}

#[test]
fn the_note_does_not_hide_the_reason_of_a_step_that_was_not_run_or_a_stopped_command() {
    // The disk filled: the NOT RUN sentence is the same with and without the note.
    let reason =
        "ran out of disk: couldn't create a temp dir: No space left on device (os error 28)";
    let mut full = cargo_step(
        TestCommandSource::Detected,
        Some(101),
        &format!("NOT RUN: {reason}\n{NOTE_LINE}\nerror: ...\n"),
    );
    full.counts_from = Some("not run".to_string());
    let s = report(vec![full]).summary();
    assert_eq!(s.sentence(), format!("NOT RUN: `cargo test` ({reason})."));
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
    assert_eq!(s.claim(), None);
    // A stopped command: the sentence and the limit note are the same, and the plan note comes beside them.
    let mut stopped = report(vec![cargo_step(
        TestCommandSource::Detected,
        None,
        &format!("{NOTE_LINE}\n"),
    )]);
    stopped.status = TestReportStatus::TimedOut;
    stopped.reason = Some("a command was stopped at the report time limit".to_string());
    let s = stopped.summary();
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
    assert!(s.limit_note().is_some());
    assert_eq!(
        s.sentence(),
        "`cargo test` timed out after 1 s; the commands that finished are listed in the report."
    );
}

#[test]
fn a_report_that_ran_clean_keeps_its_claim_and_gets_the_note_beside_it() {
    let mut green = cargo_step(
        TestCommandSource::Detected,
        Some(0),
        &format!("{NOTE_LINE}\nok\n"),
    );
    green.counts = Some(TestCounts {
        passed: 9,
        failed: 0,
        skipped: 0,
    });
    green.counts_from = Some("cargo".to_string());
    let s = report(vec![green]).summary();
    assert_eq!(
        s.sentence(),
        "repository tests pass in a clean checkout: 9 of 9."
    );
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
}

#[test]
fn a_summary_from_the_wire_reads_the_same_two_lines() {
    let s = report(vec![cargo_step(
        TestCommandSource::Detected,
        Some(1),
        &format!("{NOTE_LINE}\nboom\n"),
    )])
    .summary();
    let back: TestReportSummary =
        serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert_eq!(back, s);
    assert_eq!(back.plan_note(), Some(PLAN_NOTE));
    // A summary an older build wrote has one line of reason, or none.
    let mut old = back.clone();
    old.reason =
        Some("NOT RUN: `docker compose up` (the session has no container runtime)".to_string());
    assert_eq!(old.plan_note(), None);
    old.reason = None;
    assert_eq!(old.plan_note(), None);
}

// ---- the note of a workspace guess that was never started (issue 1473) -----------------------------------------------------------------
//
// By default agentd lists a guessed whole-workspace `cargo test` as not run without starting it: no exit code, no time, no limit.
// The note must not say that the command runs. Every step that started keeps `PLAN_NOTE` byte for byte.

/// The reason agentd gives the left-out guess (`GUESS_WORKSPACE_NOT_RUN` of agentd's report).
const I1473_REASON: &str = "no test command is named and this guess builds every member; name one in .ham/test-command or with --test-command";
const I1473_NOTE: &str = "The repository names no test command, so the harness chose `cargo test` from the manifest (Cargo.toml). It would run the tests of the whole workspace, 14 members, but it was not started. A `.ham/test-command` file in the repository names a narrower command.";

/// The step agentd writes for the left-out guess: made by `TestStep::not_run`, with the plan note under the NOT RUN line.
fn i1473_left_out() -> TestStep {
    let mut s = TestStep::not_run(
        TestStepRole::Test,
        TestCommandSource::Detected,
        "cargo test",
        I1473_REASON,
        None,
    );
    s.output_tail = format!("NOT RUN: {I1473_REASON}\n{NOTE_LINE}");
    s
}

#[test]
fn i1473_the_note_of_a_guess_that_never_started_says_it_would_run_and_was_not_started() {
    let step = i1473_left_out();
    assert_eq!(step.plan_note_members(), Some(14));
    let s = report(vec![step]).summary();
    assert_eq!(
        s.sentence(),
        format!("NOT RUN: `cargo test` ({I1473_REASON}).")
    );
    let note = s.plan_note().unwrap();
    assert_eq!(note, I1473_NOTE);
    assert!(note.contains("would run"), "{note}");
    assert!(note.contains("was not started"), "{note}");
    assert!(!note.contains("It runs"), "{note}");
    // The note does not repeat the reason: the sentence carries it.
    assert!(!note.contains(I1473_REASON), "{note}");
    assert_eq!(banned_claim_word(note), None);
    assert_eq!(s.claim(), None);
}

#[test]
fn i1473_a_started_not_run_step_a_stopped_one_and_one_that_ran_keep_the_note_they_had() {
    let mut missing = cargo_step(
        TestCommandSource::Detected,
        Some(127),
        &format!("NOT RUN: cargo is not installed here\n{NOTE_LINE}\nsh: 1: cargo: not found\n"),
    );
    missing.counts_from = Some("not run".to_string());
    let mut stopped = cargo_step(TestCommandSource::Detected, None, &format!("{NOTE_LINE}\n"));
    stopped.limit_s = Some(300);
    let ran = cargo_step(
        TestCommandSource::Detected,
        Some(0),
        &format!("{NOTE_LINE}\nok\n"),
    );
    for step in [missing, stopped, ran] {
        let s = report(vec![step.clone()]).summary();
        assert_eq!(s.plan_note(), Some(PLAN_NOTE), "{step:?}");
    }
}

#[test]
fn i1473_a_left_out_step_with_an_exit_code_keeps_the_note_of_a_started_step() {
    let mut step = i1473_left_out();
    step.exit_code = Some(101);
    let s = report(vec![step]).summary();
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
}

#[test]
fn i1473_a_left_out_step_that_took_time_keeps_the_note_of_a_started_step() {
    let mut step = i1473_left_out();
    step.duration_ms = 1;
    let s = report(vec![step]).summary();
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
}

#[test]
fn i1473_a_left_out_step_with_a_limit_keeps_the_note_of_a_started_step() {
    let mut step = i1473_left_out();
    step.limit_s = Some(300);
    let s = report(vec![step]).summary();
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
}

#[test]
fn i1473_a_step_not_marked_not_run_keeps_the_note_of_a_started_step() {
    // The same fields as the left-out step, but agentd did not mark it as not run, so its output opens with the plan note.
    let mut step = i1473_left_out();
    step.counts_from = None;
    step.output_tail = format!("{NOTE_LINE}\n");
    assert!(!step.is_not_run());
    assert_eq!(step.plan_note_members(), Some(14));
    let s = report(vec![step]).summary();
    assert_eq!(s.plan_note(), Some(PLAN_NOTE));
}

#[test]
fn i1473_a_stored_report_of_the_left_out_step_reads_the_new_note() {
    // A step as a stored test-report.json holds it: no `exitCode`, no `limitS`, `durationMs` 0, marked not run.
    let step: TestStep = serde_json::from_value(json!({
        "role": "test",
        "source": "detected",
        "command": "cargo test",
        "durationMs": 0,
        "countsFrom": "not run",
        "outputTail": format!("NOT RUN: {I1473_REASON}\n{NOTE_LINE}"),
    }))
    .unwrap();
    assert_eq!(step, i1473_left_out());
    let s = report(vec![step]).summary();
    assert_eq!(s.plan_note(), Some(I1473_NOTE));
    let back: TestReportSummary =
        serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
    assert_eq!(back.plan_note(), Some(I1473_NOTE));
}

// ---- pytest stopped while collecting the tests --------------------------------------------------------------------

/// The end of the pilot's output: pytest stopped while it collected the tests and ran none.
const COLLECTION_STOP_TAIL: &str = "E   ModuleNotFoundError: No module named 'flask'\nHint: make sure your test modules/packages have valid Python names.\n=========================== short test summary info ============================\nERROR tests/test_a.py\n!!!!!!!!!!!!!!!!!!! Interrupted: 381 errors during collection !!!!!!!!!!!!!!!!!!!\n381 errors in 21.45s\n";

fn stopped_in_collection(tail: &str) -> TestStep {
    let mut s = step(TestStepRole::Test, "python3 -m pytest -q", Some(2), None);
    s.output_tail = tail.to_string();
    s
}

#[test]
fn i1076_a_pytest_stop_during_collection_is_said_as_errors_and_never_as_failed_tests() {
    let s = report(vec![stopped_in_collection(COLLECTION_STOP_TAIL)]).summary();
    assert_eq!(s.collection_errors, Some(381));
    assert_eq!(s.counts, None);
    assert_eq!(s.claim(), None);
    let sentence = s.sentence();
    assert_eq!(
        sentence,
        "`python3 -m pytest -q` exited 2 in a clean checkout; pytest stopped while collecting the tests, with 381 errors during collection, so that command ran no test."
    );
    assert_eq!(banned_claim_word(&sentence), None);
    assert_eq!(
        s.details,
        [
            "`python3 -m pytest -q`: exit 2, stopped while collecting the tests (381 errors during collection)."
        ]
    );
    let one = report(vec![stopped_in_collection(
        "!!!!!!!! Interrupted: 1 error during collection !!!!!!!!\n1 error in 0.20s\n",
    )])
    .summary();
    assert_eq!(one.collection_errors, Some(1));
    assert!(
        one.sentence()
            .ends_with("with 1 error during collection, so that command ran no test."),
        "{}",
        one.sentence()
    );
}

#[test]
fn i1076_errors_of_tests_that_ran_and_other_outputs_are_no_collection_stop() {
    // A summary with errors of tests that ran has no stop line: the step keeps its counts and the wording of before.
    let mut ran = step(
        TestStepRole::Test,
        "python3 -m pytest -q",
        Some(1),
        Some((5, 2, 0)),
    );
    ran.output_tail = "===== 5 passed, 2 errors in 1.20s =====\n".into();
    let s = report(vec![ran]).summary();
    assert_eq!(s.collection_errors, None);
    assert_eq!(
        s.sentence(),
        "`python3 -m pytest -q` exited 1 in a clean checkout; the runner reported 5 passed, 2 failed."
    );
    // A step with counts keeps them even when an earlier run in its output stopped during collection.
    let mut later = stopped_in_collection(COLLECTION_STOP_TAIL);
    later.counts = Some(TestCounts {
        passed: 3,
        failed: 1,
        skipped: 0,
    });
    assert_eq!(report(vec![later]).summary().collection_errors, None);
    // A line that only looks like it, and a step that passed, are no stop.
    for tail in [
        "Interrupted: 3 errors during setup\n",
        "Interrupted: many errors during collection\n",
        "note: Interrupted: 3 errors during collection\n",
    ] {
        assert_eq!(
            report(vec![stopped_in_collection(tail)])
                .summary()
                .collection_errors,
            None,
            "{tail}"
        );
    }
}

#[test]
fn i1076_the_collection_errors_member_is_left_out_when_unset_and_round_trips_when_set() {
    let s = report(vec![stopped_in_collection(COLLECTION_STOP_TAIL)]).summary();
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["collectionErrors"], json!(381));
    let back: TestReportSummary = serde_json::from_value(v).unwrap();
    assert_eq!(back, s);
    let plain = report(vec![test_step(0, Some((3, 0, 0)))]).summary();
    let v = serde_json::to_value(&plain).unwrap();
    assert!(v.get("collectionErrors").is_none(), "{v}");
}

// ---- pytest steps over different test files --------------------------------------------------------

#[test]
fn i1078_pytest_steps_over_different_test_files_add_up() {
    let s = report(vec![
        step(TestStepRole::Setup, "uv sync --frozen", Some(0), None),
        runner_step(
            "uv run --frozen --no-sync python -m pytest -q tests/test_patched_import_copies.py",
            "pytest",
            (2, 0, 0),
        ),
        runner_step(
            "uv run --frozen --no-sync python -m pytest -q tests/test_normal_model_campaign_flow.py",
            "pytest",
            (24, 0, 0),
        ),
    ])
    .summary();
    assert_eq!(s.counts, counts(26, 0, 0));
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 26 of 26")
    );
    // Each step may name several files, and failures and skips add up too.
    let mut failing = report(vec![
        runner_step(
            "pytest tests/test_a.py tests/test_b.py",
            "pytest",
            (4, 1, 1),
        ),
        runner_step("pytest -v ./tests/test_c.py::test_x", "pytest", (1, 1, 0)),
    ]);
    for st in &mut failing.steps {
        st.exit_code = Some(1);
    }
    assert_eq!(failing.summary().counts, counts(5, 2, 1));
}

#[test]
fn i1078_pytest_steps_that_may_share_tests_keep_the_largest() {
    for (a, b) in [
        // The same file, or a test of a file the other step names.
        (
            "python3 -m pytest -q tests/test_a.py",
            "python3 -m pytest -q tests/test_a.py",
        ),
        (
            "python3 -m pytest -q tests/test_a.py",
            "python3 -m pytest -q ./tests/test_a.py::test_x",
        ),
        // A file after an option that takes it as its value, a folder, the whole suite and a settings file.
        (
            "python3 -m pytest --ignore tests/test_a.py",
            "python3 -m pytest --ignore tests/test_b.py",
        ),
        (
            "python3 -m pytest -q tests/test_a.py",
            "python3 -m pytest -q tests",
        ),
        (
            "python3 -m pytest -q tests/test_a.py",
            "python3 -m pytest -q",
        ),
        (
            "python3 -m pytest -c tests/pytest.ini",
            "python3 -m pytest -c tests/other.ini",
        ),
        // Shell syntax may move the place a file is read from.
        (
            "cd api && pytest tests/test_a.py",
            "cd web && pytest tests/test_b.py",
        ),
        // No pytest word: the runner's own files are not known.
        ("make test-a", "make test-b"),
    ] {
        let s = report(vec![
            runner_step(a, "pytest", (3, 0, 0)),
            runner_step(b, "pytest", (5, 0, 0)),
        ])
        .summary();
        assert_eq!(s.counts, counts(5, 0, 0), "{a} | {b}");
    }
    // Another runner over two named files keeps the largest, as before.
    let s = report(vec![
        runner_step("npx jest src/a.test.js", "jest", (3, 0, 0)),
        runner_step("npx jest src/b.test.js", "jest", (5, 0, 0)),
    ])
    .summary();
    assert_eq!(s.counts, counts(5, 0, 0));
}

// ---- the run's own test command file ---------------------------------------

/// The pilot's commands: an install line, then two focused test commands.
const SENT: &str = "# the acceptance tests of this run\nsetup: uv sync --frozen\nuv run --frozen --no-sync python -m pytest -q tests/test_a.py\nuv run --frozen --no-sync python -m pytest -q tests/test_b.py\n";

#[test]
fn i1069_the_test_command_member_is_left_out_when_unset_and_round_trips_when_set() {
    let base = json!({
        "prompt": "Add a function.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
        "rules": []
    });
    let plain: StartDirectRunRequest = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(plain.test_command, None);
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("testCommand")
            .is_none()
    );
    let mut with = base;
    with["testCommand"] = json!(SENT);
    let r: StartDirectRunRequest = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(r.test_command.as_deref(), Some(SENT));
    assert_eq!(serde_json::to_value(&r).unwrap(), with);
}

#[test]
fn i1069_the_test_command_file_of_a_run_is_checked_in_the_form_of_ham_test_command() {
    use harness_protocol::direct::{MAX_TEST_STEPS, check_test_command};
    let long = format!("pytest {}\n", "x".repeat(MAX_REPORT_COMMAND_CHARS));
    let tests = "pytest -q\n".repeat(MAX_TEST_STEPS + 1);
    let steps = format!("{}pytest -q\n", "setup: true\n".repeat(MAX_REPORT_STEPS));
    for ok in [
        "pytest -q\n",
        SENT,
        "setup: npm ci\r\nnpm test\r\n",
        "pytest -q",
        tests.as_str(),
    ] {
        assert_eq!(check_test_command(ok), Ok(()), "{ok:?}");
    }
    for (bad, words) in [
        ("", "the test command file names no test command"),
        (
            "# nothing yet\n\n",
            "the test command file names no test command",
        ),
        (
            "setup: uv sync --frozen\n",
            "the test command file names no test command",
        ),
        (
            "pytest -q\nsetup:\n",
            "line 2 of the test command file names no command",
        ),
        (
            long.as_str(),
            "line 1 of the test command file is longer than 2000 characters",
        ),
        (
            "pytest\t-q\n",
            "line 1 of the test command file holds a control character",
        ),
        (
            steps.as_str(),
            "the test command file names 65 commands; the report runs at most 64",
        ),
    ] {
        let why = check_test_command(bad).unwrap_err();
        assert!(why.contains(words), "{bad:?}: {why}");
    }
}

// ---- a test command file runs every command up to the report's step bound (issue 1278) ------------------------------------------------

/// The sentence of a file over the step bound: the count, the bound and why no setting raises it.
fn over_the_bound(count: usize) -> String {
    format!(
        "the test command file names {count} commands; the report runs at most {MAX_REPORT_STEPS}: that many outputs of the default length fill one report, which the worker and the service hold in memory, so no setting raises the bound"
    )
}

#[test]
fn i1278_a_test_command_file_of_18_test_commands_passes_the_check() {
    use harness_protocol::direct::check_test_command;
    let mut text = String::from("setup: uv sync --frozen\n");
    for i in 0..18 {
        text.push_str(&format!("uv run --frozen pytest -q tests/part{i}\n"));
    }
    assert_eq!(check_test_command(&text), Ok(()));
}

#[test]
fn i1278_a_file_of_as_many_test_commands_as_the_report_has_steps_passes_and_one_more_line_is_refused()
 {
    use harness_protocol::direct::check_test_command;
    let full = "pytest -q\n".repeat(MAX_REPORT_STEPS);
    assert_eq!(check_test_command(&full), Ok(()));
    // Comments and blank lines are no commands.
    let commented = format!("# the checks\n\n{full}# end\n");
    assert_eq!(check_test_command(&commented), Ok(()));
    for over in [
        "pytest -q\n".repeat(MAX_REPORT_STEPS + 1),
        format!("setup: uv sync --frozen\n{full}"),
    ] {
        assert_eq!(
            check_test_command(&over),
            Err(over_the_bound(MAX_REPORT_STEPS + 1))
        );
    }
}

#[test]
#[allow(clippy::assertions_on_constants)] // the tests pin the values of constants on purpose
fn i1278_the_step_bound_is_as_many_outputs_of_the_default_length_as_one_report_holds() {
    use harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES;
    // Runtime assertions, not a const block: on a tree whose bound is lower the test must fail as a test, not stop the test program's build.
    assert!(MAX_REPORT_STEPS >= 64, "{MAX_REPORT_STEPS}");
    assert!(
        MAX_REPORT_STEPS * DEFAULT_REPORT_TAIL_BYTES <= MAX_REPORT_BYTES,
        "{MAX_REPORT_STEPS} outputs of {DEFAULT_REPORT_TAIL_BYTES} bytes"
    );
}

// ---- the step list of EVIDENCE.md never drops a step without saying so (review of issue 1278) --------------------------------------------

/// A report of `n` test commands that each passed, named `tests/part<i>`.
fn many_test_commands(n: usize) -> TestReport {
    report(
        (0..n)
            .map(|i| {
                step(
                    TestStepRole::Test,
                    &format!("python3 -m pytest -q tests/part{i}"),
                    Some(0),
                    Some((12, 0, 0)),
                )
            })
            .collect(),
    )
}

#[test]
fn d1278fix_a_report_of_20_test_commands_lists_the_first_and_counts_the_others() {
    use harness_protocol::direct::MAX_SUMMARY_DETAILS;
    let s = many_test_commands(20).summary();
    assert_eq!(s.details.len(), MAX_SUMMARY_DETAILS, "{:?}", s.details);
    for (i, line) in s.details[..MAX_SUMMARY_DETAILS - 1].iter().enumerate() {
        assert_eq!(
            line,
            &format!("`python3 -m pytest -q tests/part{i}`: exit 0, 12 passed, 0 failed."),
            "{:?}",
            s.details
        );
    }
    assert_eq!(
        s.details[MAX_SUMMARY_DETAILS - 1],
        "5 more steps are not listed here; evidence/test-report.json lists every step."
    );
    // One step past the room: the count line takes the place of the 16th line, so it counts two.
    let s = many_test_commands(MAX_SUMMARY_DETAILS + 1).summary();
    assert_eq!(
        s.details.last().map(String::as_str),
        Some("2 more steps are not listed here; evidence/test-report.json lists every step.")
    );
    // A report whose lines fit lists every step and no count.
    let s = many_test_commands(MAX_SUMMARY_DETAILS).summary();
    assert_eq!(s.details.len(), MAX_SUMMARY_DETAILS);
    assert!(
        s.details.iter().all(|l| !l.contains("not listed here")),
        "{:?}",
        s.details
    );
}

/// The head line agentd writes on the first step of a report whose test command file named 70 commands, of which it ran the first 64.
const FILE_LEFT_OUT: &str = "PLAN NOTE: left out 6 of 70 commands of the test command file";

#[test]
fn d1278fix_commands_of_a_test_command_file_past_the_step_bound_are_counted_in_the_details() {
    use harness_protocol::direct::MAX_SUMMARY_DETAILS;
    let note = format!(
        "The report took the first {MAX_REPORT_STEPS} of the 70 commands of the test command file and left out the other 6: one report holds at most {MAX_REPORT_STEPS} steps."
    );
    let mut r = many_test_commands(MAX_REPORT_STEPS);
    r.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n{}", r.steps[0].output_tail);
    let s = r.summary();
    assert_eq!(s.details.len(), MAX_SUMMARY_DETAILS, "{:?}", s.details);
    assert_eq!(s.details[1], note, "{:?}", s.details);
    assert_eq!(
        s.details[MAX_SUMMARY_DETAILS - 1],
        "50 more steps are not listed here; evidence/test-report.json lists every step."
    );
    // The line stays when the report is cut to its size: a cut takes the front of the longest outputs, the first step's among equals.
    let mut big = many_test_commands(MAX_REPORT_STEPS);
    for s in &mut big.steps {
        s.output_tail = "x".repeat(300 * 1024);
    }
    big.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n{}", big.steps[0].output_tail);
    let b = big.bounded();
    assert!(b.steps[0].output_truncated);
    assert!(
        b.steps[0]
            .output_tail
            .starts_with(&format!("{FILE_LEFT_OUT}\n"))
    );
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
    assert!(
        b.summary().details.contains(&note),
        "{:?}",
        b.summary().details
    );
    // The line is read only at the head of a step that is no service step; further down it is the command's own output, and a line
    // whose numbers do not add up is not agentd's.
    let mut below = many_test_commands(2);
    below.steps[1].output_tail = format!("ok\n{FILE_LEFT_OUT}\n");
    let mut service = many_test_commands(2);
    service.steps[0].role = TestStepRole::Setup;
    service.steps[0].command = "ham-services postgres".into();
    service.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n");
    let mut odd = many_test_commands(2);
    odd.steps[0].output_tail =
        "PLAN NOTE: left out 70 of 6 commands of the test command file\n".into();
    let mut none = many_test_commands(2);
    none.steps[0].output_tail =
        "PLAN NOTE: left out 0 of 6 commands of the test command file\n".into();
    let mut padded = many_test_commands(2);
    padded.steps[0].output_tail =
        "PLAN NOTE: left out 06 of 70 commands of the test command file\n".into();
    for r in [below, service, odd, none, padded, many_test_commands(3)] {
        let s = r.summary();
        assert!(
            s.details.iter().all(|l| !l.contains("test command file")),
            "{:?}",
            s.details
        );
    }
}

#[test]
fn d1278fix_the_count_of_a_file_past_the_step_bound_survives_a_tail_over_the_tail_bound() {
    // The first step printed more than one step may keep: the cut to the tail bound takes the front, and the line is put back inside it.
    let mut r = many_test_commands(2);
    r.steps[0].output_tail = format!(
        "{FILE_LEFT_OUT}\n{}",
        "y".repeat(MAX_REPORT_TAIL_BYTES + 10)
    );
    let b = r.bounded();
    assert!(b.steps[0].output_truncated);
    assert!(
        b.steps[0].output_tail.len() <= MAX_REPORT_TAIL_BYTES,
        "{}",
        b.steps[0].output_tail.len()
    );
    assert!(
        b.steps[0]
            .output_tail
            .starts_with(&format!("{FILE_LEFT_OUT}\ny"))
    );
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
    // A step whose line a cut did not reach keeps its output byte for byte.
    let mut small = many_test_commands(2);
    small.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n12 passed in 0.31s\n");
    let kept = small.steps[0].output_tail.clone();
    assert_eq!(small.bounded().steps[0].output_tail, kept);
}
// ---- no command is dropped from the report without a line that says so, also beside service steps (second review of issue 1278) -------

/// The detail line of the commands of a test command file that the report left out: it took the first `named - left`.
fn file_left_out_detail(left: usize, named: usize) -> String {
    format!(
        "The report took the first {} of the {named} commands of the test command file and left out the other {left}: one report holds at most {MAX_REPORT_STEPS} steps.",
        named - left
    )
}

/// The sentence of the Tests line for the same commands.
fn file_left_out_sentence(left: usize, named: usize) -> String {
    format!(
        "The report left out {left} of the {named} commands of the test command file; details are in EVIDENCE.md."
    )
}

#[test]
fn d1278fixfix_the_tests_line_counts_the_commands_of_a_test_command_file_left_out() {
    let mut r = many_test_commands(MAX_REPORT_STEPS);
    r.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n{}", r.steps[0].output_tail);
    let s = r.summary();
    assert!(
        s.details.contains(&file_left_out_detail(6, 70)),
        "{:?}",
        s.details
    );
    let sentence = s.sentence();
    assert!(
        sentence.contains(&file_left_out_sentence(6, 70)),
        "{sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
    // A report that left nothing out says nothing of it.
    let sentence = many_test_commands(3).summary().sentence();
    assert!(!sentence.contains("left out"), "{sentence}");
}

/// A report of a service step and the 64 commands that a test command file of 70 gave, as agentd made it before the second review: the
/// cut of `bounded()` drops the last command.
fn service_and_file_steps(named_note: Option<&str>) -> TestReport {
    let mut service = step(TestStepRole::Setup, "ham-services postgres", Some(0), None);
    service.output_tail =
        "STAND-IN: the local PostgreSQL server stands in for compose service db\n".into();
    let mut steps = vec![service];
    for i in 0..MAX_REPORT_STEPS {
        let mut s = step(
            TestStepRole::Test,
            &format!("python3 -m pytest -q tests/part{i}"),
            Some(0),
            Some((12, 0, 0)),
        );
        s.source = TestCommandSource::TestCommandFile;
        steps.push(s);
    }
    if let Some(note) = named_note {
        steps[1].output_tail = format!("{note}\n{}", steps[1].output_tail);
    }
    report(steps)
}

#[test]
fn d1278fixfix_a_cut_of_bounded_to_the_step_bound_counts_every_command_it_drops() {
    // The file named 70: the plan took 64 and said so; the service step in front pushes the last of them past the bound.
    let b = service_and_file_steps(Some(FILE_LEFT_OUT)).bounded();
    assert_eq!(b.steps.len(), MAX_REPORT_STEPS);
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
    let s = b.summary();
    assert!(
        s.details.contains(&file_left_out_detail(7, 70)),
        "{:?}",
        s.details
    );
    assert!(
        s.sentence().contains(&file_left_out_sentence(7, 70)),
        "{}",
        s.sentence()
    );
    // A file of 64 with no line of its own: the cut writes one, which counts the command it dropped.
    let b = service_and_file_steps(None).bounded();
    assert_eq!(b.steps.len(), MAX_REPORT_STEPS);
    let s = b.summary();
    assert!(
        s.details.contains(&file_left_out_detail(1, 64)),
        "{:?}",
        s.details
    );
    assert!(
        s.sentence().contains(&file_left_out_sentence(1, 64)),
        "{}",
        s.sentence()
    );
    // Steps of no test command file: the cut counts the steps of the report it dropped.
    let b = many_test_commands(MAX_REPORT_STEPS + 2).bounded();
    assert_eq!(b.steps.len(), MAX_REPORT_STEPS);
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
    let s = b.summary();
    assert!(
        s.details.contains(&format!(
            "The report kept the first {MAX_REPORT_STEPS} of its {} steps and left out the other 2: one report holds at most {MAX_REPORT_STEPS} steps.",
            MAX_REPORT_STEPS + 2
        )),
        "{:?}",
        s.details
    );
    assert!(
        s.sentence().contains(&format!(
            "The report left out 2 of its {} steps; details are in EVIDENCE.md.",
            MAX_REPORT_STEPS + 2
        )),
        "{}",
        s.sentence()
    );
    // The line a cut wrote survives the second `bounded()` that run-session applies, byte for byte.
    let again = b.clone().bounded();
    assert_eq!(again, b);
}

#[test]
fn d1278fixfix_the_cut_to_the_tail_bound_leaves_no_piece_of_the_count_line() {
    // The output with the line is just under the tail bound: the command's own output fits beside the line, so nothing is cut.
    let mut r = many_test_commands(2);
    let rest = "y".repeat(MAX_REPORT_TAIL_BYTES - FILE_LEFT_OUT.len() - 1 - 10);
    r.steps[0].output_tail = format!("{FILE_LEFT_OUT}\n{rest}");
    let before = r.steps[0].output_tail.clone();
    assert!(before.len() < MAX_REPORT_TAIL_BYTES);
    let b = r.bounded();
    assert_eq!(b.steps[0].output_tail, before);
    assert!(
        !b.steps[0].output_truncated,
        "none of the command's output was cut"
    );
    // The command's own output is over the bound: it is cut, and the line stands once, whole, at the head.
    let mut r = many_test_commands(2);
    r.steps[0].output_tail = format!(
        "{FILE_LEFT_OUT}\n{}",
        "z".repeat(MAX_REPORT_TAIL_BYTES - 20)
    );
    let b = r.bounded();
    assert!(b.steps[0].output_truncated);
    assert!(b.steps[0].output_tail.len() <= MAX_REPORT_TAIL_BYTES);
    assert!(
        b.steps[0]
            .output_tail
            .starts_with(&format!("{FILE_LEFT_OUT}\nz"))
    );
    assert_eq!(
        b.steps[0]
            .output_tail
            .matches("commands of the test command file")
            .count(),
        1
    );
    assert_eq!(b.validate(RUN, HEAD), Ok(()));
}

// ---- what the reading of pytest's files cannot tell keeps the largest, and the sentence of a stop speaks of its own command -----------------
// (re-review of the fixes of the pilot's two reports)

#[test]
fn i1078_a_file_after_an_unknown_option_or_a_folder_beside_the_files_keeps_the_largest() {
    for (a, b, first, second) in [
        // `-rA` takes no next word, but the reading cannot tell, so `tests/test_a.py` may be a file of both steps.
        (
            "pytest -rA tests/test_a.py tests/test_b.py",
            "pytest -q tests/test_a.py",
            (30, 0, 0),
            (10, 0, 0),
        ),
        // A folder holds files the other step may name.
        (
            "pytest -q tests/test_a.py tests/unit",
            "pytest -q tests/unit/test_x.py",
            (50, 0, 0),
            (5, 0, 0),
        ),
    ] {
        let s = report(vec![
            runner_step(a, "pytest", first),
            runner_step(b, "pytest", second),
        ])
        .summary();
        assert_eq!(s.counts, counts(first.0, 0, 0), "{a} | {b}");
    }
}

/// More commands whose files the reading cannot tell apart keep the largest: a folder after an option the reading does not know (it may
/// take no value, as `-rA` and `--strict-markers` do), one file spelled two ways, a path that leaves its folder or starts at the root, the end
/// of pytest's options (`--`), a pattern the shell expands, and a command that runs in another folder.
#[test]
fn i1078_more_commands_whose_files_the_reading_cannot_tell_apart_keep_the_largest() {
    for (a, b, first, second) in [
        (
            "pytest -q tests/test_a.py -rA tests/unit",
            "pytest -q tests/unit/test_x.py",
            (50, 0, 0),
            (5, 0, 0),
        ),
        (
            "pytest -q tests/test_a.py --strict-markers tests/unit",
            "pytest -q tests/unit/test_x.py",
            (50, 0, 0),
            (5, 0, 0),
        ),
        (
            "pytest -q tests//test_a.py",
            "pytest -q tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "pytest -q tests/./test_a.py",
            "pytest -q tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "pytest -q tests/sub/../test_a.py",
            "pytest -q tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "pytest -q /work/repo/tests/test_a.py",
            "pytest -q tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "pytest -q ~/repo/tests/test_a.py",
            "pytest -q tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "pytest -- tests/test_a.py -shared.py",
            "pytest -- tests/test_b.py -shared.py",
            (30, 0, 0),
            (25, 0, 0),
        ),
        (
            "pytest -q tests/test_a.py tests/test_*.py",
            "pytest -q tests/test_b.py",
            (30, 0, 0),
            (10, 0, 0),
        ),
        (
            "env -C api pytest -q tests/test_a.py",
            "pytest -q api/tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
        (
            "uv run --directory api pytest -q tests/test_a.py",
            "pytest -q api/tests/test_a.py",
            (10, 0, 0),
            (10, 0, 0),
        ),
    ] {
        let s = report(vec![
            runner_step(a, "pytest", first),
            runner_step(b, "pytest", second),
        ])
        .summary();
        assert_eq!(s.counts, counts(first.0.max(second.0), 0, 0), "{a} | {b}");
    }
}

/// The value of an option known to take one is no file of the command, also when it ends in `.py`: steps over other files still add up.
#[test]
fn i1078_the_value_of_a_known_option_is_no_file_and_the_steps_still_add_up() {
    for (a, b) in [
        (
            "pytest -q tests/test_a.py --ignore tests/test_c.py",
            "pytest -q tests/test_b.py",
        ),
        (
            "pytest -q -k slow tests/test_a.py",
            "pytest -q tests/test_b.py",
        ),
        (
            "python3 -m pytest -q -p no:cacheprovider tests/test_a.py",
            "python3 -m pytest -q tests/test_b.py",
        ),
        (
            "pytest -q --deselect tests/test_b.py::test_x tests/test_a.py",
            "pytest -q tests/test_b.py",
        ),
    ] {
        let s = report(vec![
            runner_step(a, "pytest", (30, 0, 0)),
            runner_step(b, "pytest", (10, 0, 0)),
        ])
        .summary();
        assert_eq!(s.counts, counts(40, 0, 0), "{a} | {b}");
    }
}

#[test]
fn i1076_the_sentence_of_a_collection_stop_speaks_of_its_own_command() {
    let s = report(vec![
        runner_step("python3 -m pytest -q tests/test_a.py", "pytest", (7, 0, 0)),
        stopped_in_collection(COLLECTION_STOP_TAIL),
    ])
    .summary();
    assert_eq!(s.collection_errors, Some(381));
    assert_eq!(
        s.sentence(),
        "1 of 2 test commands failed in a clean checkout. `python3 -m pytest -q` exited 2; pytest stopped while collecting its tests, with 381 errors during collection, so none of its tests ran."
    );
    assert_eq!(banned_claim_word(&s.sentence()), None);
}

#[test]
fn i1076_a_command_stopped_at_its_time_limit_is_no_collection_stop() {
    let mut stopped = step(TestStepRole::Test, "python3 -m pytest -q", None, None);
    stopped.output_tail = COLLECTION_STOP_TAIL.to_string();
    assert!(stopped.timed_out);
    let s = report(vec![stopped]).summary();
    assert_eq!(s.collection_errors, None);
    assert!(!s.sentence().contains("collecting"), "{}", s.sentence());
}
