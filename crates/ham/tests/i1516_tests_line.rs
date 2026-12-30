//! Issue 1516 on the screens of `ham`: the line is computed anew from the steps of the zip's report. A worker up to release 5.78 did not list the
//! commands behind the one a time stopped, so a count of what it lists can be too low: the line of its zip gives none. The zip's
//! `evidence/direct.json` names the protocol of the worker that made the report.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    TestCommandSource, TestReport, TestReportStatus, TestStep, TestStepRole,
};
use serde_json::{Value, json};
use std::io::Write as _;

const DEADLINE: &str = "a command was stopped at the run's deadline";
const STAGE: &str = "a command was stopped when the report's overall time ran out";
const OWN: &str = "a command was stopped at the report time limit";
const NO_RESULT: &str = "`./mvnw verify` has no result: the session has no container runtime";
const COUNT: &str = " of 2 test commands had ended";

/// The words of the `Tests` line of a zip whose report `reason` ended under its last listed command. `record` is `evidence/direct.json`.
fn line_of(label: &str, reason: &str, record: Option<Value>) -> String {
    let no_runtime = not_run("./mvnw verify", "the session has no container runtime");
    let line = line_of_steps(
        label,
        reason,
        record,
        vec![no_runtime, ran("make slow", None)],
    );
    assert!(line.contains(NO_RESULT), "{line}");
    line
}

fn not_run(command: &str, why: &str) -> TestStep {
    let from = TestCommandSource::TestCommandFile;
    TestStep::not_run(TestStepRole::Test, from, command, why, None)
}

/// A command that ran; `None`: a limit or a time stopped it.
fn ran(command: &str, exit_code: Option<i32>) -> TestStep {
    TestStep {
        exit_code,
        timed_out: exit_code.is_none(),
        limit_s: Some(300),
        duration_ms: 300_000,
        counts_from: None,
        output_tail: String::new(),
        ..not_run(command, "")
    }
}

/// The same for a report of `steps`.
fn line_of_steps(label: &str, reason: &str, record: Option<Value>, steps: Vec<TestStep>) -> String {
    let mut report = TestReport {
        schema_version: 1,
        run_id: "01M4XTESTRUNDIRECT00000001".into(),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        status: TestReportStatus::TimedOut,
        reason: Some(reason.into()),
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    };
    report.summary = Some(report.summary());
    let dir = support::scratch(label);
    let path = dir.join("calc.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    let mut entry = |name: &str, body: Vec<u8>| {
        zip.start_file(format!("calc-1/evidence/{name}"), options)
            .unwrap();
        zip.write_all(&body).unwrap();
    };
    entry("test-report.json", serde_json::to_vec(&report).unwrap());
    if let Some(record) = record {
        entry("direct.json", serde_json::to_vec(&record).unwrap());
    }
    zip.finish().unwrap();
    ham::report::tests_text(&ham::report::summary_of_zip(&path).unwrap())
}

fn worker(protocol: &str) -> Option<Value> {
    Some(json!({"summary": {"versions": {"agentd": "0.1.0", "protocol": protocol}}}))
}

#[test]
fn i1516_p3_the_line_of_an_older_workers_zip_gives_no_count() {
    for reason in [DEADLINE, STAGE] {
        for protocol in ["1.92.0", "1.86.0", "1.38.0"] {
            let line = line_of("i1516-old", reason, worker(protocol));
            assert!(!line.contains(COUNT), "{protocol}: {line}");
        }
    }
    // Up to release 5.66 a command at its own limit ended the report too.
    let line = line_of("i1516-own-old", OWN, worker("1.85.0"));
    assert!(!line.contains(COUNT), "{line}");
}

/// Whatever stands in front of the stopped command, no line of such a zip counts the plan.
#[test]
fn i1516_p3_no_mix_of_commands_in_an_older_workers_zip_is_counted() {
    let step = |kind: usize, n: usize| {
        let command = format!("make t{n}");
        let building = harness_protocol::direct::guess_still_building_reason(300);
        match kind {
            0 => ran(&command, Some(0)),
            1 => ran(&command, Some(1)),
            2 => ran(&command, None),
            3 => not_run(&command, "the session has no container runtime"),
            4 => not_run(&command, &building),
            _ => not_run(&command, "ran out of disk (0 of 8000 MiB free)"),
        }
    };
    for mix in 0..36 {
        for reason in [DEADLINE, STAGE] {
            let steps = vec![step(mix / 6, 0), step(mix % 6, 1), ran("make slow", None)];
            let line = line_of_steps("i1516-mix", reason, worker("1.92.0"), steps);
            assert!(!line.contains("had ended"), "{mix}: {line}");
        }
    }
}

#[test]
fn i1516_p3_a_zip_that_names_no_worker_gives_no_count() {
    for (n, record) in [
        None,
        Some(json!({"summary": null})),
        worker("next"),
        worker("1.93"),
    ]
    .into_iter()
    .enumerate()
    {
        let line = line_of(&format!("i1516-none-{n}"), DEADLINE, record);
        assert!(!line.contains(COUNT), "{n}: {line}");
    }
}

/// A guard, green before the change too: a worker that lists every command keeps the count.
#[test]
fn i1516_guard_a_worker_that_lists_the_plan_keeps_the_count() {
    for (reason, protocol) in [
        (DEADLINE, "1.93.0"),
        (STAGE, "1.93.0"),
        (DEADLINE, "1.100.0"),
        (DEADLINE, "2.0.0"),
        (OWN, "1.86.0"),
        (OWN, "1.93.0"),
    ] {
        let line = line_of("i1516-new", reason, worker(protocol));
        assert!(line.contains(COUNT), "{protocol}: {line}");
    }
}
