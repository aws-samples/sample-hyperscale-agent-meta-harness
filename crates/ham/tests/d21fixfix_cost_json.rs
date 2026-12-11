//! The review of the cost range on the client (issue 21): the JSON of `ham watch --json` and `ham pull --json` never carries the high end of a
//! range alone as if it were exact. `usd` is the low end, the base price (the meaning it had before the range existed), and `usdHigh`, the
//! long-context price, is there only when the cost is a range; an exact cost has `usd` alone.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, watch};
use harness_protocol::common::Usage;
use harness_protocol::direct::DirectOutcome;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;
use support::{AKID, Fake, REGION, SECRET, TOKEN, creds};

/// A model with a long-context tier above 272,000 prompt tokens.
const SOL: &str = "us.openai.gpt-6.1-sol";
/// A model without a tier.
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

/// One session of many short requests on GPT-6.1 Sol: the prompt adds up to 1,500,000 tokens, past the threshold, though no request may
/// have passed it. The base price is 0.088 + 0.22 + 0.1595 + 0.0275 = 0.495 USD, the long-context price 0.176 + 0.33 + 0.319 + 0.055 = 0.88.
const SOL_SESSION: Usage = Usage {
    input_tokens: 40_000,
    output_tokens: 20_000,
    cache_read_input_tokens: 1_450_000,
    cache_write_input_tokens: 10_000,
};
const LOW: f64 = 0.495;
const HIGH: f64 = 0.88;

/// The usage of the existing card test: 1.40 USD on Claude Sonnet 5.5, one price.
const SONNET_SESSION: Usage = Usage {
    input_tokens: 100_000,
    output_tokens: 100_000,
    cache_read_input_tokens: 1_000_000,
    cache_write_input_tokens: 0,
};

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 4,
        base: Duration::from_millis(10),
    })
}

async fn finished_run(fake: &Fake, prompt: &str, model: &str, usage: Usage) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let run = api(fake)
        .start_direct_run(&req, &format!("k-{}", prompt.replace(' ', "-")))
        .await
        .unwrap()
        .run_id;
    fake.mem
        .complete_direct_run_on(&run, model, DirectOutcome::ReportedDone, None);
    fake.mem.record_direct_usage(&run, model, usage);
    run
}

/// The last JSON line of `ham watch <run> --json`, through the library.
async fn watch_json(fake: &Fake, run: &str, label: &str) -> Value {
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: Some(support::scratch(label)),
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch(&api(fake), run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().last().unwrap()).unwrap()
}

fn close(v: &Value, want: f64) -> bool {
    v.as_f64().is_some_and(|x| (x - want).abs() < 1e-9)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fixfix_watch_json_of_a_range_gives_usd_as_the_low_end_and_usd_high() {
    let fake = Fake::start().await;
    let run = finished_run(&fake, "range watch", SOL, SOL_SESSION).await;
    let last = watch_json(&fake, &run, "d21fixfix-watch-range").await;
    assert!(
        close(&last["usd"], LOW),
        "usd must be the low end {LOW}: {last}"
    );
    assert!(
        close(&last["usdHigh"], HIGH),
        "usdHigh must be the high end {HIGH}: {last}"
    );
    assert_eq!(last["tokens"], 1_520_000, "{last}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fixfix_watch_json_of_an_exact_cost_gives_usd_alone() {
    let fake = Fake::start().await;
    let run = finished_run(&fake, "exact watch", SONNET, SONNET_SESSION).await;
    let last = watch_json(&fake, &run, "d21fixfix-watch-exact").await;
    assert!(close(&last["usd"], 1.4), "{last}");
    assert!(last.get("usdHigh").is_none(), "{last}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d21fixfix_pull_json_follows_the_same_rule() {
    let fake = Fake::start().await;
    let range = finished_run(&fake, "range pull", SOL, SOL_SESSION).await;
    let exact = finished_run(&fake, "exact pull", SONNET, SONNET_SESSION).await;
    let h = home(&fake, "d21fixfix-pull");
    let o = ham(&h, &["pull", &range, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert!(close(&v["usd"], LOW), "usd must be the low end {LOW}: {v}");
    assert!(close(&v["usdHigh"], HIGH), "usdHigh must be {HIGH}: {v}");
    let o = ham(&h, &["pull", &exact, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert!(close(&v["usd"], 1.4), "{v}");
    assert!(v.get("usdHigh").is_none(), "{v}");
}

// ---- the binary -----------------------------------------------------------------------------------------------------------

struct Home {
    root: PathBuf,
    downloads: PathBuf,
}

fn home(fake: &Fake, label: &str) -> Home {
    let root = support::scratch(label);
    let h = Home {
        downloads: root.join("downloads"),
        root,
    };
    std::fs::create_dir_all(&h.downloads).unwrap();
    std::fs::create_dir_all(h.root.join("config/ham")).unwrap();
    std::fs::write(
        h.root.join("config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = h.root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        h.root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(h.root.join("aws-credentials"), "").unwrap();
    h
}

async fn ham(h: &Home, args: &[&str]) -> Output {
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
        .env("HOME", &h.root)
        .env("XDG_CONFIG_HOME", h.root.join("config"))
        .env("XDG_STATE_HOME", h.root.join("state"))
        .env("XDG_CACHE_HOME", h.root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", &h.downloads)
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(90), cmd.output())
        .await
        .expect("the command did not return within 90 s")
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A stage that predates the low end answers `costUsd` as the long-context price (the lines' sum) and gives no low end: the JSON still
/// marks the range with `usdHigh`, so a script never reads that price as exact.
#[test]
fn d21fixfix_a_range_without_a_low_end_still_carries_usd_high() {
    let d: harness_protocol::api::v1::RunDetail = serde_json::from_value(json!({
        "summary": {"runId": "01K5ZQ4T8M3N6P7R9S0V1W2X3A", "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
                    "createdAt": "2026-10-14T20:00:00Z", "ownerPrincipalArn": support::ME},
        "tokensUsed": 1_520_000, "costUsd": HIGH,
        "cost": {"pricesVersion": "p", "turnsWithoutUsage": 0, "lines": [
            {"modelId": SOL, "engine": "cline", "usd": HIGH, "tier": {"kind": "long-context", "thresholdTokens": 272_000},
             "usage": {"inputTokens": 40_000, "outputTokens": 20_000, "cacheReadInputTokens": 1_450_000, "cacheWriteInputTokens": 10_000}}]}
    }))
    .unwrap();
    let usage = ham::pull::card(Some(&d), None).usage.unwrap();
    let mut o = serde_json::Map::new();
    ham::pull::insert_usage_json(&mut o, &usage);
    let v = Value::Object(o);
    assert!(
        close(&v["usdHigh"], HIGH),
        "a range must carry usdHigh even without its low end: {v}"
    );
    assert!(close(&v["usd"], HIGH), "{v}");
}
