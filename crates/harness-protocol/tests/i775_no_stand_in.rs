//! Issue 775: the Compose services a repository declares that the clean-checkout report started no server for. agentd writes a
//! `NO STAND-IN:` head line for each on the first step of the report; the summary reads them there and only there, turns each into a detail
//! line and says them in one sentence behind the result. The exit codes, the counts, the failing command and the claim stay what the steps
//! give: a line never turns a failed step into a passed one, and a step that passed keeps its claim.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    NO_STAND_IN_PREFIX, TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep,
    TestStepRole, banned_claim_word,
};

fn step(command: &str, exit: i32, passed: u32, failed: u32, tail: &str) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::Detected,
        command: command.into(),
        exit_code: Some(exit),
        timed_out: false,
        duration_ms: 10,
        limit_s: Some(300),
        counts: Some(TestCounts {
            passed,
            failed,
            skipped: 0,
        }),
        counts_from: Some("pytest".into()),
        output_tail: tail.into(),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    }
}

fn line(service: &str, image: &str) -> String {
    format!(
        "{NO_STAND_IN_PREFIX}compose service {service} ({image} in compose.yaml) was not started: the worker image has no local server for {}; the Compose container does not run",
        image.split(':').next().unwrap()
    )
}

#[test]
fn i775_a_failed_step_keeps_its_exit_code_and_counts_and_the_sentence_names_the_service() {
    let tail = format!(
        "{}\ndial tcp 127.0.0.1:6379: connect: connection refused\n2 passed, 1 failed in 0.02s",
        line("cache", "redis:7")
    );
    let r = report(vec![step("python3 -m pytest -q", 1, 2, 1, &tail)]);
    assert_eq!(
        r.steps[0].no_stand_ins(),
        [
            "compose service cache (redis:7 in compose.yaml) was not started: the worker image has no local server for redis; the Compose container does not run"
        ]
    );
    let s = r.summary();
    assert_eq!(s.exit_code, Some(1));
    assert_eq!(s.claim(), None);
    assert!(!s.all_exit_zero);
    assert_eq!(s.failed_command.as_deref(), Some("python3 -m pytest -q"));
    assert_eq!(
        s.counts,
        Some(TestCounts {
            passed: 2,
            failed: 1,
            skipped: 0
        })
    );
    assert!(s.needs.is_empty(), "no NEEDS: line was written: {s:?}");
    assert_eq!(
        s.details,
        [
            "`python3 -m pytest -q`: exit 1, 2 passed, 1 failed.",
            "compose service cache (redis:7 in compose.yaml) was not started: the worker image has no local server for redis; the Compose container does not run."
        ]
    );
    let sentence = s.sentence();
    assert!(
        sentence.ends_with(
            " The report started no local server for 1 Compose service the repository declares: cache (redis:7); details are in EVIDENCE.md."
        ),
        "{sentence}"
    );
    assert!(sentence.contains("exited 1"), "{sentence}");
    assert_eq!(banned_claim_word(&sentence), None);
}

#[test]
fn i775_a_passing_suite_keeps_its_claim_and_says_what_was_not_started() {
    let tail = format!(
        "{}\n{}\n4 passed in 0.02s",
        line("cache", "redis:7"),
        line("db2", "mysql:8")
    );
    let r = report(vec![step("python3 -m pytest -q", 0, 4, 0, &tail)]);
    let s = r.summary();
    assert!(s.all_exit_zero);
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 4 of 4")
    );
    let sentence = s.sentence();
    assert!(
        sentence.starts_with("repository tests pass in a clean checkout: 4 of 4."),
        "{sentence}"
    );
    assert!(
        sentence.ends_with(
            " The report started no local server for 2 Compose services the repository declares: cache (redis:7) and db2 (mysql:8); details are in EVIDENCE.md."
        ),
        "{sentence}"
    );
}

#[test]
fn i775_the_lines_are_read_at_the_head_of_the_first_step_only() {
    // A line the command printed below its own output is the command's.
    let printed = format!("4 passed in 0.02s\n{}", line("cache", "redis:7"));
    let r = report(vec![step("python3 -m pytest -q", 0, 4, 0, &printed)]);
    assert!(r.steps[0].no_stand_ins().is_empty());
    assert_eq!(r.summary().details.len(), 1);
    // A line at the head of a later step is not read.
    let r = report(vec![
        step("python3 -m pytest -q", 0, 4, 0, "4 passed in 0.02s"),
        step(
            "npm test",
            0,
            3,
            0,
            &format!("{}\n3 passed", line("cache", "redis:7")),
        ),
    ]);
    let s = r.summary();
    assert!(
        !s.sentence().contains("Compose service"),
        "{}",
        s.sentence()
    );
    assert!(s.details.iter().all(|d| !d.contains("was not started")));
}

#[test]
fn i775_the_line_that_counts_the_others_is_said_in_the_sentence() {
    let mut head: Vec<String> = (0..8)
        .map(|i| line(&format!("svc{i}"), "redis:7"))
        .collect();
    head.push(format!(
        "{NO_STAND_IN_PREFIX}3 more compose services were not started"
    ));
    let tail = format!("{}\n1 failed in 0.1s", head.join("\n"));
    let r = report(vec![step("python3 -m pytest -q", 1, 0, 1, &tail)]);
    let s = r.summary();
    // The details name the first three and count the other eight: the step's own line, three services and one count.
    assert_eq!(s.details.len(), 5, "{:?}", s.details);
    assert_eq!(s.details[4], "8 more compose services were not started.");
    assert!(s.details[3].starts_with("compose service svc2 (redis:7 in compose.yaml)"));
    let sentence = s.sentence();
    assert!(
        sentence.ends_with(
            " The report started no local server for 11 Compose services the repository declares: svc0 (redis:7), svc1 (redis:7) and svc2 (redis:7), and 8 more; details are in EVIDENCE.md."
        ),
        "{sentence}"
    );
}

#[test]
fn i775_a_cut_tail_loses_a_line_of_the_form_that_the_cut_brought_to_its_head() {
    // An output over the bound of a step: `bounded` keeps the end, and a line of the form that then leads it is the command's.
    let max = harness_protocol::direct::MAX_REPORT_TAIL_BYTES;
    let head = line("cache", "redis:7");
    // The cut keeps the last `max` bytes: the line of the form and the output behind it are exactly that many, so the line is the first
    // line kept and the filler in front of it goes.
    let after = "z".repeat(max - head.len() - 1);
    let tail = format!("yyyyyyyyyy\n{head}\n{after}");
    let s = step("python3 -m pytest -q", 1, 0, 1, &tail);
    let r = report(vec![s]).bounded();
    assert!(r.steps[0].output_truncated);
    assert!(
        r.steps[0].no_stand_ins().is_empty(),
        "{}",
        &r.steps[0].output_tail[..r.steps[0].output_tail.len().min(200)]
    );
}

#[test]
fn i775_the_lines_about_services_leave_the_steps_their_lines() {
    // Twelve test commands and eleven services the report did not start: the details still hold the line of every command, and the
    // services take at most four lines (three named, one that counts the others).
    let mut head: Vec<String> = (0..8)
        .map(|i| line(&format!("svc{i}"), "redis:7"))
        .collect();
    head.push(format!(
        "{NO_STAND_IN_PREFIX}3 more compose services were not started"
    ));
    let mut steps = vec![step(
        "bash scripts/test-0.sh",
        1,
        0,
        1,
        &format!("{}\n1 failed in 0.1s", head.join("\n")),
    )];
    for i in 1..12 {
        steps.push(step(
            &format!("bash scripts/test-{i}.sh"),
            0,
            1,
            0,
            "1 passed",
        ));
    }
    let s = report(steps).summary();
    for i in 0..12 {
        let command = format!("`bash scripts/test-{i}.sh`:");
        assert!(
            s.details.iter().any(|d| d.starts_with(&command)),
            "{command} {:?}",
            s.details
        );
    }
    let services: Vec<&String> = s
        .details
        .iter()
        .filter(|d| d.contains("compose service"))
        .collect();
    assert_eq!(services.len(), 4, "{services:?}");
    assert_eq!(services[3], "8 more compose services were not started.");
    // The sentence still counts all eleven.
    assert!(
        s.sentence().contains(
            "for 11 Compose services the repository declares: svc0 (redis:7), svc1 (redis:7) and svc2 (redis:7), and 8 more;"
        ),
        "{}",
        s.sentence()
    );
}

#[test]
fn i775_a_detail_line_cut_at_its_bound_still_names_the_service_in_the_sentence() {
    // Names of 80 characters, the longest agentd writes: the detail line is cut to its bound from its end, and the sentence still reads
    // the service and the image at its start.
    let (service, image) = ("s".repeat(80), format!("{}:7", "r".repeat(78)));
    let head = format!(
        "{NO_STAND_IN_PREFIX}compose service {service} ({image} in docker-compose.yaml) was not started: the local PostgreSQL server stands in for compose service {} only; the Compose container does not run",
        "d".repeat(80)
    );
    let r = report(vec![step(
        "python3 -m pytest -q",
        1,
        0,
        1,
        &format!("{head}\n1 failed"),
    )]);
    let s = r.summary();
    assert_eq!(
        s.details[1].chars().count(),
        harness_protocol::direct::MAX_SUMMARY_DETAIL_CHARS
    );
    assert!(
        s.sentence()
            .contains(&format!("declares: {service} ({image}); details")),
        "{}",
        s.sentence()
    );
}
