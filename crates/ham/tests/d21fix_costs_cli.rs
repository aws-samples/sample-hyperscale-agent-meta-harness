//! The review of the cost totals (issues 21 and 845) on the client. `ham costs` reads every configured backend and merges their answers (by
//! run every row, by model and by day the added totals), names the backends it read and the one it could not read (the answer is then
//! partial); `--backend <alias>` reads one. A stage of the protocol raise that declares the route and does not serve it (422
//! `costs-not-served`) gets the one sentence that names `ham update`. A long-context range shows both ends on the card and on the run
//! screen's header.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Usage;
use harness_protocol::store::RunItem;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{AKID, Fake, ME, REGION, SECRET, TOKEN};

const R1: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const R2: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn seed(fake: &Fake, run: &str, created: &str, model: &str, usage: Usage) {
    let item: RunItem = serde_json::from_value(json!({
        "runId": run, "ownerPrincipalArn": ME, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "complete", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": created, "version": 3
    }))
    .unwrap();
    fake.mem.inner.lock().unwrap().runs.insert(run.into(), item);
    fake.mem.record_direct_usage(run, model, usage);
}

fn sonnet(input: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: 1_000,
        ..Usage::default()
    }
}

/// A temp HOME whose config names `backends` (the first is the top-level `default`, the others `[[backend]]` tables by alias), each with the
/// test credential profile.
fn home(label: &str, backends: &[(&str, &str)]) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    let mut config = format!(
        "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
        backends[0].1
    );
    if backends.len() > 1 {
        config.push_str("configVersion = 1\n");
    }
    for (alias, endpoint) in &backends[1..] {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n"
        ));
    }
    std::fs::write(root.join(".config/ham/config.toml"), config).unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n",
            script.display()
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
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
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("HAMH_NO_DEPRECATION_NOTICES", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .expect("the command did not return within 90 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// An address that refuses every connection while the test process lives.
async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/live")
}

async fn two_stages() -> (Arc<Fake>, Arc<Fake>) {
    let a = Fake::start_with(false).await;
    let b = Fake::start_with(false).await;
    seed(&a, R1, "2026-12-08T09:00:00Z", SONNET, sonnet(100_000));
    seed(&b, R2, "2026-12-08T10:00:00Z", SONNET, sonnet(50_000));
    (a, b)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fix_costs_reads_every_backend_and_merges_and_backend_reads_one() {
    let (a, b) = two_stages().await;
    let root = home(
        "d21fix-costs-two",
        &[("default", &a.endpoint), ("spare", &b.endpoint)],
    );
    let o = ham(&root, &["costs"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    // Claude Sonnet 5.5 on both: 100,000 + 50,000 input and 2 x 1,000 output tokens; 0.21 + 0.11 USD.
    let row = out
        .lines()
        .find(|l| l.starts_with(SONNET))
        .expect("a Sonnet row");
    assert!(
        row.contains("152,000") && row.contains("0.32"),
        "{}",
        said(&o)
    );
    assert!(out.contains("default, spare"), "{}", said(&o));
    let o = ham(&root, &["costs", "--by", "run", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let runs: Vec<&str> = v["byRun"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["key"].as_str().unwrap())
        .collect();
    assert_eq!(runs, [R2, R1], "{v}");
    assert_eq!(v["backends"], json!(["default", "spare"]), "{v}");
    assert!(v.get("partial").is_none(), "{v}");
    // `--backend` reads one backend.
    let o = ham(&root, &["costs", "--backend", "spare", "--by", "run"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains(R2) && !out.contains(R1), "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fix_a_backend_that_is_down_makes_the_totals_partial_and_is_named() {
    let (a, b) = two_stages().await;
    let down = closed_port().await;
    let root = home(
        "d21fix-costs-down",
        &[
            ("default", &a.endpoint),
            ("spare", &b.endpoint),
            ("lab", &down),
        ],
    );
    let o = ham(&root, &["costs"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("lab was not read"), "{}", said(&o));
    assert!(out.contains("lower bounds"), "{}", said(&o));
    assert!(out.contains("0.32"), "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fix_a_stage_that_declares_the_route_without_serving_it_gives_one_sentence() {
    let fake = Fake::start_with(false).await;
    fake.faults.costs_not_served.store(true, Ordering::SeqCst);
    let root = home("d21fix-costs-422", &[("default", &fake.endpoint)]);
    let o = ham(&root, &["costs"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let lines: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        lines,
        [format!("ham: {}", ham::costs_cmd::PREDATES)],
        "{}",
        said(&o)
    );
}

/// A detail as the stage answers it for a session of many short requests on GPT-6.1 Sol: `costUsd` is the base price (the least it can
/// cost) and the line holds the long-context price (the most).
fn range_detail() -> harness_protocol::api::v1::RunDetail {
    serde_json::from_value(json!({
        "summary": {"runId": R1, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
                    "createdAt": "2026-10-14T20:00:00Z", "ownerPrincipalArn": ME},
        "objective": "Build a todo API with tests", "tokensUsed": 1_520_000, "costUsd": 0.4625,
        "cost": {"pricesVersion": "p", "turnsWithoutUsage": 0, "lines": [
            {"modelId": SOL, "engine": "cline", "usd": 0.88, "tier": {"kind": "long-context", "thresholdTokens": 272_000},
             "cacheWriteUsd": 0.055, "cacheReadUsd": 0.319,
             "usage": {"inputTokens": 40_000, "outputTokens": 20_000, "cacheReadInputTokens": 1_450_000, "cacheWriteInputTokens": 10_000}}]}
    }))
    .unwrap()
}

#[test]
fn d21fix_the_card_and_the_run_header_show_both_ends_of_a_range() {
    let d = range_detail();
    let usage = ham::pull::card(Some(&d), None).usage.unwrap();
    assert_eq!(usage.usd, Some(0.88));
    assert!(
        usage
            .line()
            .starts_with("Tokens    1520000  USD at most 0.88, at least 0.46"),
        "{}",
        usage.line()
    );
    use ham::tui::{App, DirectSettings, Msg};
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.open_run(R1);
    app.update(Msg::Detail(Ok(Box::new(d))));
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 20)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let first: String = (0..160).map(|x| buf[(x, 0)].symbol().to_string()).collect();
    assert!(first.contains("$0.46 to $0.88"), "{first}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fix_a_backend_that_does_not_answer_does_not_hold_up_the_totals() {
    let (a, b) = two_stages().await;
    // Every call to the second stage hangs for ten minutes, as a backend that stops answering.
    b.faults.v1_hang_from.store(1, Ordering::SeqCst);
    let root = home(
        "d21fix-costs-hang",
        &[("default", &a.endpoint), ("spare", &b.endpoint)],
    );
    let started = std::time::Instant::now();
    let o = ham(&root, &["costs"]).await;
    let took = started.elapsed();
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("spare was not read"), "{}", said(&o));
    assert!(out.contains("0.21"), "{}", said(&o));
    assert!(took < Duration::from_secs(60), "ham costs took {took:?}");
}
