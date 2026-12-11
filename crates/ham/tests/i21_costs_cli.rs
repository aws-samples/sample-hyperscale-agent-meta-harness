//! A long run of a model with a long-context tier is priced at the tier.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Usage;
use harness_protocol::store::RunItem;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{AKID, Fake, ME, REGION, SECRET, TOKEN};

const MINE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3A";
const LONG: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3B";
const NOT_MINE: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3C";
const OTHER: &str = "arn:aws:sts::111122223333:assumed-role/Admin/someone";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn run_item(id: &str, owner: &str, created: &str) -> RunItem {
    serde_json::from_value(json!({
        "runId": id, "ownerPrincipalArn": owner, "promptSha256": "cd".repeat(32),
        "target": {"mode": "s3-only"}, "status": "complete", "phase": "green",
        "enginePolicyVersion": 0, "createdAt": created, "version": 3
    }))
    .unwrap()
}

fn usage(input: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: 1_000,
        cache_read_input_tokens: 10_000,
        cache_write_input_tokens: 2_000,
    }
}

fn seed(fake: &Fake, run: &str, owner: &str, created: &str, model: &str, input: u64) {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .insert(run.into(), run_item(run, owner, created));
    fake.mem.record_direct_usage(run, model, usage(input));
}

fn world(fake: &Fake) {
    seed(fake, MINE, ME, "2026-12-08T09:00:00Z", SONNET, 100_000);
    seed(fake, LONG, ME, "2026-12-09T09:00:00Z", SOL, 300_000);
    seed(
        fake,
        NOT_MINE,
        OTHER,
        "2026-12-08T10:00:00Z",
        SONNET,
        9_000_000,
    );
}

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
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
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The program with `args`, as a script runs it (no terminal), ended after 60 s: a command that follows a run that never ends would hang.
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
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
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

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i21_costs_prints_a_table_by_model_with_cache_usd_and_the_total() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i21-costs");
    let o = ham(&root, &["costs"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = stdout(&o);
    let first = out.lines().next().unwrap_or_default();
    assert!(first.starts_with("MODEL"), "{}", said(&o));
    for want in ["TOKENS", "USD", "CACHE WRITE", "CACHE READ"] {
        assert!(first.contains(want), "{want}\n{}", said(&o));
    }
    // Claude Sonnet 5.5: 100,000 x 2.00 + 10,000 x 0.20 + 2,000 x 2.50 + 1,000 x 10.00 per million = 0.217 USD, 113,000 tokens.
    let sonnet = out
        .lines()
        .find(|l| l.starts_with(SONNET))
        .expect("a Sonnet row");
    assert!(
        sonnet.contains("113,000") && sonnet.contains("0.22"),
        "{sonnet}"
    );
    // GPT-6.1 Sol: 312,000 prompt tokens, above 272,000, so at the tier: 300,000 x 4.40 + 10,000 x 0.22 + 2,000 x 5.50 + 1,000 x 16.50.
    let sol = out.lines().find(|l| l.starts_with(SOL)).expect("a Sol row");
    assert!(sol.contains("313,000") && sol.contains("1.35"), "{sol}");
    let total = out
        .lines()
        .find(|l| l.starts_with("total"))
        .expect("a total");
    assert!(
        total.contains("426,000") && total.contains("1.57"),
        "{total}"
    );
    assert!(
        !out.contains("9,013,000"),
        "another caller's run is not counted\n{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i21_costs_by_run_and_by_day_with_a_range() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i21-costs-by");
    let o = ham(&root, &["costs", "--by", "run"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = stdout(&o);
    assert!(out.starts_with("RUN"), "{}", said(&o));
    assert!(out.contains(MINE) && out.contains(LONG), "{}", said(&o));
    assert!(!out.contains(NOT_MINE), "{}", said(&o));
    let o = ham(&root, &["costs", "--by", "day", "--since", "2026-12-09"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = stdout(&o);
    assert!(out.starts_with("DAY"), "{}", said(&o));
    assert!(
        out.contains("2026-12-09") && !out.contains("2026-12-08"),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i21_costs_json_prints_the_stages_answer_as_one_document() {
    let fake = Fake::start_with(false).await;
    world(&fake);
    let root = home(&fake, "i21-costs-json");
    let o = ham(&root, &["costs", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let v: Value = serde_json::from_str(stdout(&o).trim()).expect("one JSON document");
    let answer: harness_protocol::api::v1::CostsResponse =
        serde_json::from_value(v.clone()).unwrap();
    let runs: Vec<&str> = answer.by_run.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(runs, [LONG, MINE], "{v}");
    assert_eq!(answer.by_model.len(), 2, "{v}");
    assert_eq!(answer.by_day.len(), 2, "{v}");
    assert!(
        answer
            .by_model
            .iter()
            .all(|r| r.cache_write_usd.is_some() && r.cache_read_usd.is_some()),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i21_a_stage_without_the_route_gives_one_sentence_naming_ham_update() {
    let fake = Fake::start_with(false).await;
    fake.faults.costs_missing.store(true, Ordering::SeqCst);
    let root = home(&fake, "i21-costs-old-stage");
    let o = ham(&root, &["costs"]).await;
    assert_ne!(o.status.code(), Some(0), "{}", said(&o));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    let lines: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(lines.len(), 1, "{}", said(&o));
    assert!(lines[0].contains("ham update"), "{}", said(&o));
}
