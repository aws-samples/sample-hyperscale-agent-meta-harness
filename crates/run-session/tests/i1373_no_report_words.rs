//! Issue 1373: a pull request whose clean-checkout test report was not made (`not_run`, `no_command`) must not say that the zip carries a
//! report and that a comment gives its result, and its report comment must not say what the repository's test commands did. Pull request
//! 1133 had a report skipped for time and still said both. A report that ran (`ran`, `timed_out`) keeps
//! today's words; a run with no report keeps its own.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectAttempt, DirectAttemptKind, DirectAttemptResult, DirectOutcome, DirectSwitch,
    DirectSwitchKind, REPORT_SKIPPED_NO_TIME, TestCommandSource, TestCounts, TestReport,
    TestReportStatus, TestStep, TestStepRole, banned_claim_word, s3,
};
use run_session::ops::{Op, handle};
use run_session::text::PR_DESCRIPTION_MAX_CHARS;
use serde_json::{Value, json};
use support::fakes::*;

/// The closing of a description whose report was not made (issue 1373).
const NOT_MADE_CLOSING: &str = "Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md); no clean-checkout test report was made, and a comment below says why.";
/// The closing of a description whose report was made, as it was before issue 1373.
const MADE_CLOSING: &str = "The harness made no judgment of the work. The zip carries what Cline reported and the clean-checkout test report (EVIDENCE.md); a comment below gives the report's result.";
const COMMENT_HEAD: &str = "Clean-checkout test report: ";
const COMMENT_SECOND: &str = "It records what the repository's own test commands did in a clean checkout of this head. It does not say the tests are meaningful.";

fn step(timed_out: bool) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: "python3 -m pytest -q".into(),
        exit_code: (!timed_out).then_some(0),
        timed_out,
        duration_ms: 900,
        limit_s: timed_out.then_some(300),
        counts: (!timed_out).then_some(TestCounts {
            passed: 12,
            failed: 0,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: "12 passed in 0.31s\n".into(),
        output_truncated: false,
        logged: None,
    }
}

fn ran(status: TestReportStatus, steps: Vec<TestStep>, reason: Option<&str>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status,
        reason: reason.map(str::to_string),
        started_at: Some("2026-10-16T21:00:00Z".into()),
        duration_ms: 1_200,
        steps,
        summary: None,
    }
}

fn time_skip() -> TestReport {
    TestReport::without_steps(
        RUN,
        HEAD,
        TestReportStatus::NotRun,
        Some(REPORT_SKIPPED_NO_TIME.into()),
    )
}

fn other_not_run() -> TestReport {
    TestReport::without_steps(
        RUN,
        HEAD,
        TestReportStatus::NotRun,
        Some("the clean checkout failed".into()),
    )
}

fn no_command() -> TestReport {
    TestReport::without_steps(RUN, HEAD, TestReportStatus::NoCommand, None)
}

fn timed_out() -> TestReport {
    ran(
        TestReportStatus::TimedOut,
        vec![step(false), step(true)],
        Some("a command was stopped at the report time limit"),
    )
}

fn seeded(message: &str) -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem.put_bundle();
    mem.put_summary(&summary(DirectOutcome::ReportedDone, Some(message), true));
    mem
}

fn put_report(mem: &Mem, r: &TestReport) {
    mem.put_blob(&s3::test_report_key(RUN), serde_json::to_vec(r).unwrap());
}

async fn plan(mem: &Mem) -> Value {
    let op: Op = serde_json::from_value(json!({
        "op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}
    }))
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

/// The description and the comments of the pull request `plan-delivery` asks for.
async fn pull_request(mem: &Mem) -> (String, Vec<String>) {
    let p = plan(mem).await;
    assert_eq!(p["deliver"], true, "{p}");
    let d = p["pushPr"]["description"].as_str().unwrap().to_string();
    let c = p["pushPr"]["comments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    (d, c)
}

fn report_comments(comments: &[String]) -> Vec<&String> {
    comments
        .iter()
        .filter(|c| c.starts_with(COMMENT_HEAD))
        .collect()
}

fn no_banned_word(d: &str, comments: &[String]) {
    assert_eq!(banned_claim_word(d), None, "{d}");
    for c in comments {
        assert_eq!(banned_claim_word(c), None, "{c}");
    }
}

/// What a pull request of a report that was not made must say: the closing of issue 1373, no claim of a report in the zip or of a comment
/// with its result, and one report comment with its sentence alone.
async fn assert_not_made(r: TestReport, sentence: &str) {
    let mem = seeded("Added pct(a, b).");
    put_report(&mem, &r);
    let (d, comments) = pull_request(&mem).await;
    assert!(
        d.ends_with(NOT_MADE_CLOSING),
        "TRIGGER PRESENT: the description of a report that was not made does not say so: {d}"
    );
    assert!(
        !d.contains("the clean-checkout test report (EVIDENCE.md)"),
        "{d}"
    );
    assert!(
        !d.contains("a comment below gives the report's result"),
        "{d}"
    );
    let rc = report_comments(&comments);
    assert_eq!(rc.len(), 1, "{comments:?}");
    assert_eq!(
        rc[0].as_str(),
        format!("{COMMENT_HEAD}{sentence}"),
        "{comments:?}"
    );
    assert!(!rc[0].contains("own test commands did"), "{}", rc[0]);
    assert!(
        !rc[0].contains("does not say the tests are meaningful"),
        "{}",
        rc[0]
    );
    no_banned_word(&d, &comments);
}

#[tokio::test]
async fn i1373_a_report_skipped_for_time_says_no_report_was_made() {
    assert_not_made(
        time_skip(),
        "The clean-checkout test report was not made: test report skipped: not enough time before the run deadline.",
    )
    .await;
}

#[tokio::test]
async fn i1373_a_report_not_made_for_another_reason_says_no_report_was_made() {
    assert_not_made(
        other_not_run(),
        "The clean-checkout test report was not made: the clean checkout failed.",
    )
    .await;
}

#[tokio::test]
async fn i1373_a_run_with_no_test_command_says_no_report_was_made() {
    assert_not_made(
        no_command(),
        "No test command was found, so no clean-checkout test report was made.",
    )
    .await;
}

#[tokio::test]
async fn i1373_a_report_that_ran_or_timed_out_keeps_both_lines_and_its_closing() {
    for r in [
        ran(TestReportStatus::Ran, vec![step(false)], None),
        timed_out(),
    ] {
        let mem = seeded("Added pct(a, b).");
        put_report(&mem, &r);
        let (d, comments) = pull_request(&mem).await;
        assert!(d.ends_with(MADE_CLOSING), "{:?}: {d}", r.status);
        let rc = report_comments(&comments);
        assert_eq!(rc.len(), 1, "{comments:?}");
        assert!(rc[0].ends_with(&format!("\n{COMMENT_SECOND}")), "{}", rc[0]);
        no_banned_word(&d, &comments);
    }
}

#[tokio::test]
async fn i1373_a_run_with_no_report_or_the_report_off_keeps_its_closing_and_has_no_report_comment()
{
    let without = seeded("Added pct(a, b).");
    let off = Mem::default();
    off.seed_with_members(
        repo_target(),
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"reportTests": false}),
    );
    off.put_bundle();
    off.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("Added pct(a, b)."),
        true,
    ));
    put_report(&off, &ran(TestReportStatus::Ran, vec![step(false)], None));
    for mem in [without, off] {
        let (d, comments) = pull_request(&mem).await;
        assert!(
            d.ends_with("Nothing in this pull request was checked by the harness. The zip carries what Cline reported (EVIDENCE.md)."),
            "{d}"
        );
        assert!(comments.is_empty(), "{comments:?}");
    }
}

fn attempt(n: u32, model: &str, ok: bool) -> DirectAttempt {
    DirectAttempt {
        n,
        kind: if n == 1 {
            DirectAttemptKind::Prompt
        } else {
            DirectAttemptKind::Resume
        },
        started_at: "2026-12-07T04:27:48Z".into(),
        ended_at: "2026-12-07T05:48:08Z".into(),
        result: if ok {
            DirectAttemptResult::Ok
        } else {
            DirectAttemptResult::ProviderError
        },
        retry_class: (!ok).then(|| "transient".to_string()),
        detail: (!ok)
            .then(|| "engine error -32603: Internal error: The operation timed out.".to_string()),
        backoff_s: None,
        model_id: Some(model.to_string()),
    }
}

/// Issues 1131 and 1196: the longest description (a message of 9,000 characters and 95 failed tries on as many routes) is cut for length,
/// and it still ends with the closing its case needs.
#[tokio::test]
async fn i1373_a_description_cut_for_length_ends_with_the_closing_of_a_report_not_made() {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    let message = "w".repeat(9_000);
    let sonnet = "global.anthropic.claude-sonnet-5-5";
    let mut s = summary(DirectOutcome::ReportedDone, Some(&message), true);
    let routes: Vec<String> = (1..96)
        .map(|i| format!("global.vendor.route-{i:02}-{}", "r".repeat(48)))
        .collect();
    s.attempts = routes
        .iter()
        .enumerate()
        .map(|(i, m)| attempt(u32::try_from(i).unwrap() + 1, m, false))
        .chain([attempt(96, sonnet, true)])
        .collect();
    s.switches = vec![DirectSwitch {
        n: 1,
        at: "2026-12-07T05:48:09Z".into(),
        from: "global.anthropic.claude-opus-5-5".into(),
        to: sonnet.into(),
        kind: DirectSwitchKind::Model,
        class: "transient".into(),
        detail: Some("engine error -32603: Internal error: The operation timed out.".into()),
    }];
    s.final_model = Some(sonnet.into());
    s.detail = Some(format!("Ran on {sonnet} after 1 switch."));
    mem.put_summary(&s);
    put_report(&mem, &time_skip());
    let (d, comments) = pull_request(&mem).await;
    assert!(
        d.chars().count() <= PR_DESCRIPTION_MAX_CHARS,
        "{}",
        d.chars().count()
    );
    assert!(
        comments
            .iter()
            .any(|c| c.starts_with("The description was cut for length")),
        "the description must be cut for this test: {comments:?}"
    );
    assert!(d.ends_with(NOT_MADE_CLOSING), "{d}");
    let rc = report_comments(&comments);
    assert_eq!(rc.len(), 1, "{comments:?}");
    assert!(!rc[0].contains("own test commands did"), "{}", rc[0]);
    no_banned_word(&d, &comments);
}

/// A run of `tries` tries (the last on Sonnet after one switch) with a last message of `message_chars`, a report skipped for time, and the
/// pushPr description and comments `plan-delivery` asks for.
async fn switched_run(tries: u32, message_chars: usize) -> (String, Vec<String>) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Repair the parser and its tests", MODEL);
    mem.put_bundle();
    let message = "w".repeat(message_chars);
    let sonnet = "global.anthropic.claude-sonnet-5-5";
    let mut s = summary(DirectOutcome::ReportedDone, Some(&message), true);
    let routes: Vec<String> = (1..tries)
        .map(|i| format!("global.vendor.route-{i:02}-{}", "r".repeat(48)))
        .collect();
    s.attempts = routes
        .iter()
        .enumerate()
        .map(|(i, m)| attempt(u32::try_from(i).unwrap() + 1, m, false))
        .chain([attempt(tries, sonnet, true)])
        .collect();
    s.switches = vec![DirectSwitch {
        n: 1,
        at: "2026-12-07T05:48:09Z".into(),
        from: "global.anthropic.claude-opus-5-5".into(),
        to: sonnet.into(),
        kind: DirectSwitchKind::Model,
        class: "transient".into(),
        detail: Some("engine error -32603: Internal error: The operation timed out.".into()),
    }];
    s.final_model = Some(sonnet.into());
    s.detail = Some(format!("Ran on {sonnet} after 1 switch."));
    mem.put_summary(&s);
    put_report(&mem, &time_skip());
    pull_request(&mem).await
}

const LAST_SWITCH: &str = "The last switch, from global.anthropic.claude-opus-5-5 to global.anthropic.claude-sonnet-5-5, followed this failure: engine error -32603: Internal error: The operation timed out.";

fn has_switch_comment(comments: &[String]) -> bool {
    comments
        .iter()
        .any(|c| c.starts_with("The description was cut for length") && c.contains(LAST_SWITCH))
}

/// Issue 1196 at the edge of the cut: the closing of a report that was not made is 7 characters longer than the closing of one that was
/// made, so a switch paragraph can fit beside the one and not beside the other. The description `plan-delivery` sends ends with the longer
/// closing; the switch comment must be judged against that same description, or the whole failure the last switch followed is lost.
#[tokio::test]
async fn i1373_a_description_cut_at_the_edge_of_the_longer_closing_keeps_the_switch_comment() {
    let tries = 60;
    let whole = |d: &str| d.contains(LAST_SWITCH);
    let (d_short, _) = switched_run(tries, 1).await;
    let (d_long, _) = switched_run(tries, 6_000).await;
    assert!(
        whole(&d_short),
        "the paragraph must fit beside a short message"
    );
    assert!(
        !whole(&d_long),
        "the paragraph must be cut beside a long message"
    );
    // The longest message beside which the description still holds the whole paragraph; one character more cuts it.
    let (mut lo, mut hi) = (1usize, 6_000usize);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if whole(&switched_run(tries, mid).await.0) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (d, comments) = switched_run(tries, hi).await;
    assert!(!whole(&d), "{d}");
    assert!(d.ends_with(NOT_MADE_CLOSING), "{d}");
    assert!(d.chars().count() <= PR_DESCRIPTION_MAX_CHARS);
    assert!(
        has_switch_comment(&comments),
        "TRIGGER PRESENT: the description was cut and no comment holds the whole switch paragraph: {comments:?}"
    );
    let (d, comments) = switched_run(tries, lo).await;
    assert!(whole(&d), "{d}");
    assert!(!has_switch_comment(&comments), "{comments:?}");
}
