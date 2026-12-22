//! Issue 1488, done-when 3: `ham pull` shows the `Tests` line when the delivered zip holds the report. Two copies that the change of issue
//! 1488 makes: a copy at the 16 MiB bound that the service writes as compact JSON (its pretty form is over the bound), and a report that the
//! worker stored without the commands' output. These are guards: the reader of `ham` did not change, so they may pass on the base too.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::report::{card_line, summary_of_zip};
use harness_protocol::direct::{
    DirectOutcome, MAX_REPORT_BYTES, MAX_REPORT_TAIL_BYTES, TestCommandSource, TestCounts,
    TestReport, TestReportStatus, TestStep, TestStepRole,
};
use std::io::Write;
use std::path::Path;
use std::process::Output;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const RUN: &str = "01M4XTESTRUNDIRECT00000001";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn step(n: u32) -> TestStep {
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
        output_tail: String::new(),
        output_truncated: false,
        logged: None,
    }
}

fn report(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: RUN.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: Some("2026-12-21T21:00:00Z".into()),
        duration_ms: 1_200,
        steps,
        summary: None,
    }
}

/// The bytes the service's encoding rule gives for `r` with its summary set: pretty JSON within the bound, else compact.
fn copy_bytes(r: &TestReport) -> Vec<u8> {
    let mut c = r.clone().bounded();
    c.summary = Some(c.summary());
    let pretty = serde_json::to_vec_pretty(&c).unwrap();
    if pretty.len() <= MAX_REPORT_BYTES {
        return pretty;
    }
    serde_json::to_vec(&c).unwrap()
}

/// Five steps whose single-byte tails make the compact copy exactly `MAX_REPORT_BYTES`.
fn at_the_bound() -> TestReport {
    let mut r = report((1..=5).map(step).collect());
    let mut probe = r.clone().bounded();
    probe.summary = Some(probe.summary());
    let empty = serde_json::to_vec(&probe).unwrap().len();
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

/// The report the worker stores when the whole one could not be stored: every output emptied and marked cut.
fn without_outputs() -> TestReport {
    let mut r = report((1..=10).map(step).collect());
    for s in &mut r.steps {
        s.output_truncated = true;
    }
    r
}

fn zip_with(body: &[u8]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file(
        format!("calc-{RUN}-0123456/evidence/test-report.json"),
        opts,
    )
    .unwrap();
    w.write_all(body).unwrap();
    w.finish().unwrap().into_inner()
}

#[test]
fn i1488_a_copy_at_the_bound_and_a_report_without_outputs_give_their_tests_line() {
    let big = copy_bytes(&at_the_bound());
    assert_eq!(big.len(), MAX_REPORT_BYTES, "the compact copy at the bound");
    let dir = support::scratch("i1488-zip");
    let path = dir.join("big.zip");
    std::fs::write(&path, zip_with(&big)).unwrap();
    drop(big);
    let s = summary_of_zip(&path).expect("the copy at the bound is read");
    assert_eq!(
        card_line(&s),
        "Tests     repository tests pass in a clean checkout: 5 of 5."
    );
    let path = dir.join("short.zip");
    std::fs::write(&path, zip_with(&copy_bytes(&without_outputs()))).unwrap();
    let s = summary_of_zip(&path).expect("the report without outputs is read");
    assert_eq!(
        card_line(&s),
        "Tests     repository tests pass in a clean checkout: 10 of 10."
    );
}

// ---- the binary: the helpers of `pull_report.rs`, kept private there ----------------------------------------------------------------

fn home(fake: &Fake, label: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::write(
        root.join("config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    root
}

async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", std::env::temp_dir())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

async fn new_run(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        serde_json::json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let plane = ham::https::HttpsPlane::new(
        &fake.endpoint,
        ham::sigv4::Signer::new(REGION, support::creds()),
    )
    .unwrap();
    ham::api::Api::new(std::sync::Arc::new(plane))
        .start_direct_run(&req, &format!("k-{}", prompt.replace(' ', "-")))
        .await
        .unwrap()
        .run_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1488_pull_prints_the_tests_line_of_a_report_without_outputs() {
    let fake = Fake::start().await;
    let root = home(&fake, "i1488-pull");
    let run = new_run(&fake, "report without outputs").await;
    fake.mem.inner.lock().unwrap().deliverable = Some(zip_with(&copy_bytes(&without_outputs())));
    fake.mem
        .complete_direct_run(&run, DirectOutcome::ReportedDone, None);
    let o = ham(&root, &["pull", &run]).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        out.lines()
            .any(|l| l == "Tests     repository tests pass in a clean checkout: 10 of 10."),
        "{out}"
    );
}
