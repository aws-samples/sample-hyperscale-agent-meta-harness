//! Issue 1283: `ham doctor` names each limit that can stop work, its measured use and where both come from, and the runs a throttled retry holds
//! back, as advice: the lines are PASS or WARN, never FAIL, and the exit code is what it was. The stage here is the local `/v1` stand-in, serving
//! a model list whose quotas carry the use the stage measured (`tpmQuota.use`, protocol 1.85.0) and an answer of `GET /v1/limits`.
//!
//! - `quota-use`, after `model-quotas`: each model's quota, its measured use, the share and both sources; an unread use with its reason.
//! - `session-limits`: the AgentCore session quotas of the account with the sessions in use and both sources; an unread limit with its reason.
//! - `throttled-runs`: the caller's runs whose current session holds a throttled retry, with the model and the count.
//! - A stage before the route (404) and a list without the member give none of these lines, so the output is what it was.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::atomic::Ordering;
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const ACCOUNT: &str = "123456789012";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_CODE: &str = "L-A4430697";
const RUN: &str = "01M9HJ4MXA2C2HD88HD7G2MC0K";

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

async fn doctor(fake: &Fake, label: &str, json_out: bool) -> Output {
    let root = home(fake, label);
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    let args: &[&str] = if json_out {
        &["--json", "doctor"]
    } else {
        &["doctor"]
    };
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", &root)
        .env("HOME", &root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .stdin(Stdio::null());
    cmd.output().await.unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// This build's stage list with a quota and a measured use on Claude Opus 5.5.
fn served(used: Option<Value>) -> String {
    let mut v =
        serde_json::to_value(control_api::direct_models::stage_list_of(None, None, None)).unwrap();
    for row in v["models"].as_array_mut().unwrap() {
        if row["id"] == OPUS {
            let mut q = json!({"code": OPUS_CODE, "account": ACCOUNT, "region": "us-east-1", "state": "available", "value": 2_000_000u64});
            if let Some(u) = &used {
                q["use"] = u.clone();
            }
            row["tpmQuota"] = q;
        }
    }
    v.to_string()
}

fn measured() -> Value {
    json!({"state": "read", "tokensPerMinute": 1_500_000u64, "windowMinutes": 15,
           "source": format!("CloudWatch AWS/Bedrock EstimatedTPMQuotaUsage (ModelId {OPUS}), highest minute of the last 15 min, us-east-1, account {ACCOUNT}")})
}

fn limits(throttled: bool) -> String {
    let runs = if throttled {
        json!([{"runId": RUN, "model": OPUS, "retries": 2, "session": 1, "lastAt": "2026-12-11T05:03:00Z"}])
    } else {
        json!([])
    };
    json!({"limits": [
        {"kind": "sessions", "service": "bedrock-agentcore", "code": "L-3E5722B2", "account": ACCOUNT, "region": "us-west-2",
         "state": "read", "value": 5000, "inUse": {"state": "read", "count": 3,
         "source": "CloudWatch AWS/Bedrock-AgentCore ActiveSessionCount (Service AgentCore.Runtime), highest minute of the last 5 min"}},
        {"kind": "session-starts", "service": "bedrock-agentcore", "code": "L-8EE2AEA2", "account": ACCOUNT,
         "region": "us-west-2", "state": "unread", "reason": "the read was throttled (TooManyRequestsException)"}
    ], "throttled": runs})
    .to_string()
}

async fn stage(used: Option<Value>, answer: Option<String>) -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(true).await;
    *fake.faults.models_answer.lock().unwrap() = Some(served(used));
    match answer {
        Some(a) => *fake.faults.limits_answer.lock().unwrap() = Some(a),
        None => fake.faults.limits_missing.store(true, Ordering::SeqCst),
    }
    fake
}

fn line<'a>(out: &'a str, name: &str) -> Vec<&'a str> {
    out.lines()
        .filter(|l| l.split(' ').nth(1) == Some(name))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1283_doctor_names_each_limit_its_use_and_its_source_and_exits_0() {
    let fake = stage(Some(measured()), Some(limits(false))).await;
    let o = doctor(&fake, "i1283-doctor", false).await;
    let out = text(&o.stdout);
    assert_eq!(
        o.status.code(),
        Some(0),
        "advice never changes the exit code: {out}{}",
        text(&o.stderr)
    );
    let used = line(&out, "quota-use");
    assert_eq!(used.len(), 1, "TRIGGER PRESENT: one quota-use line: {out}");
    for word in [
        "Claude Opus 5.5",
        OPUS_CODE,
        "1.5M",
        "75%",
        "EstimatedTPMQuotaUsage",
        "Service Quotas",
        ACCOUNT,
    ] {
        assert!(used[0].contains(word), "the line names {word}: {}", used[0]);
    }
    let sessions = line(&out, "session-limits");
    assert_eq!(sessions.len(), 1, "{out}");
    assert!(
        sessions[0].starts_with("WARN "),
        "an unread limit is advice: {}",
        sessions[0]
    );
    for word in [
        "3 of 5000",
        "L-3E5722B2",
        "ActiveSessionCount",
        "L-8EE2AEA2",
        "TooManyRequestsException",
    ] {
        assert!(
            sessions[0].contains(word),
            "the line names {word}: {}",
            sessions[0]
        );
    }
    let runs = line(&out, "throttled-runs");
    assert_eq!(runs.len(), 1, "{out}");
    assert!(runs[0].starts_with("PASS "), "{}", runs[0]);
    // The order: model-quotas, then quota-use, then the two limit lines, before provider-data-sharing.
    let names: Vec<&str> = out.lines().filter_map(|l| l.split(' ').nth(1)).collect();
    let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
    assert!(
        at("model-quotas") < at("quota-use") && at("quota-use") < at("session-limits"),
        "{names:?}"
    );
    assert!(at("session-limits") < at("throttled-runs"), "{names:?}");
    // --json: the same names, each pass true.
    let o = doctor(&fake, "i1283-doctor-json", true).await;
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    for n in ["quota-use", "session-limits", "throttled-runs"] {
        let c: Vec<&Value> = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["name"] == n)
            .collect();
        assert_eq!(c.len(), 1, "{n}: {v}");
        assert_eq!(c[0]["pass"], json!(true), "{n}: {v}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1283_doctor_warns_of_a_run_a_throttled_retry_holds_back() {
    let fake = stage(Some(measured()), Some(limits(true))).await;
    let o = doctor(&fake, "i1283-doctor-throttled", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    let runs = line(&out, "throttled-runs");
    assert_eq!(runs.len(), 1, "{out}");
    assert!(runs[0].starts_with("WARN "), "{}", runs[0]);
    for word in [RUN, "Claude Opus 5.5", "2 throttled retries", "session 1"] {
        assert!(runs[0].contains(word), "the line names {word}: {}", runs[0]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1283_a_stage_before_the_limits_prints_what_it_printed() {
    let fake = stage(None, None).await;
    let o = doctor(&fake, "i1283-doctor-old", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    for n in ["quota-use", "session-limits", "throttled-runs"] {
        assert!(
            line(&out, n).is_empty(),
            "no {n} line for a stage before the route: {out}"
        );
    }
    assert_eq!(
        line(&out, "model-quotas").len(),
        1,
        "the quota line of issue 1212 stays: {out}"
    );
}
