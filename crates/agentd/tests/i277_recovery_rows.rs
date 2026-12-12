//! Issue 277: the rows of the recovery ladder that the audit `.ham/research/277/AUDIT.md` found missing at the base and that need no live
//! call.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::acp::AcpError;
use agentd::config::Config;
use agentd::direct::retry::{RetryClass, RetryPolicy, classify_failure};
use direct_support::{CfgEdit, Direct, Opts, PROMPT};
use harness_protocol::common::Protocol;
use harness_protocol::direct::{DirectModelSpec, DirectOutcome};
use serde_json::{Value, json};
use std::time::Duration;

/// The other route of the run (the same vendor, another model), so a switch would be possible.
const OTHER: &str = "global.anthropic.claude-sonnet-5-5";

fn route(id: &str) -> DirectModelSpec {
    DirectModelSpec {
        id: id.into(),
        region: "us-east-1".into(),
        protocol: Protocol::Converse,
        context_tokens: 1_000_000,
        max_output_tokens: 64_000,
        default_reasoning_effort: None,
    }
}

/// The ladder of the rig (`i297_fault_rig.rs`, `quick`): three resumes, waits of milliseconds, no probe, no question window.
fn quick() -> Option<CfgEdit> {
    Some(Box::new(|c: &mut Config| {
        c.direct.provider_retries = 3;
        c.direct.engine_stop_resumes = 1;
        c.direct.provider_retry_pause = Duration::from_millis(20);
        c.direct.failover_wait = Duration::from_millis(100);
        c.direct.failover_wait_cap = Duration::from_millis(200);
        c.direct.failover_probe = false;
        c.direct.input_margin = Duration::ZERO;
        c.direct.input_min_window = Duration::from_secs(1);
    }))
}

/// One run of the fake engine with the script `fake`, the routes `failover` after the model and the wrapper's variables `env`.
async fn run_fake(
    fake: &Value,
    failover: Vec<DirectModelSpec>,
    env: &[(&'static str, String)],
) -> Direct {
    let mut engine_env = vec![("FAKE_ACP_CLINE", "1".to_string())];
    engine_env.extend(env.iter().cloned());
    let d = Direct::start(Opts {
        prompt: format!("{PROMPT}@fake{fake}"),
        engine_env,
        failover,
        edit_cfg: quick(),
        snapshot_every_s: Some(0),
        host_plugin_dir: Some(common::scratch("no-plugins")),
        host_gitleaks: Some(None),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    d.wait_healthy().await;
    d
}

fn rpc(message: &str, data: Value) -> AcpError {
    AcpError::Rpc {
        code: -32603,
        message: message.into(),
        data: Some(data),
    }
}

/// Row 277-4: "give ... authentication errors no same-session retry". The pinned engine answers its own auth-required error (-32000) only
/// when its text test matches; an AWS signature or credential failure it does not recognise comes as -32603 with the provider's name or a
/// 401 (the structure of fork patch 0009). Another try and another route sign with the same session credentials, so the failure gets no
/// resume and no switch: class `never`. A token that expired is renewed by agentd and stays transient; a bare 403 stays one more try.
#[tokio::test(flavor = "multi_thread")]
async fn i277_an_authentication_failure_gets_no_resume_and_no_switch() {
    for name in [
        "UnrecognizedClientException",
        "InvalidSignatureException",
        "IncompleteSignatureException",
        "MissingAuthenticationTokenException",
        "SignatureDoesNotMatch",
    ] {
        let e = rpc(
            "Internal error: the request was refused",
            json!({"errorName": name, "statusCode": 403, "isRetryable": false}),
        );
        assert_eq!(classify_failure(&e), RetryClass::Never, "{name}");
    }
    let e = rpc("Internal error: Unauthorized", json!({"statusCode": 401}));
    assert_eq!(classify_failure(&e), RetryClass::Never, "a 401");
    assert_eq!(
        RetryPolicy::new(3, Duration::from_secs(5)).allowed(RetryClass::Never),
        0
    );
    // What stays as it was: an expired token passes, a 403 with no name is one more try.
    let expired = rpc(
        "Internal error: The security token included in the request is expired",
        json!({"errorName": "ExpiredTokenException", "statusCode": 403}),
    );
    assert_eq!(classify_failure(&expired), RetryClass::Transient);
    assert_eq!(
        classify_failure(&rpc("Internal error: x", json!({"statusCode": 403}))),
        RetryClass::Permanent
    );
    // The whole agent: the provider refuses the session's signature on every try. One prompt, no resume, no switch, and the run ends as
    // a provider error.
    let fake = json!({
        "work_ms": 5,
        "repeat": 3,
        "error": {
            "message": "Internal error: The security token included in the request is invalid.",
            "data": {"errorName": "UnrecognizedClientException", "statusCode": 403, "isRetryable": false}
        }
    });
    let d = run_fake(&fake, vec![route(OTHER)], &[]).await;
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError, "{s:?}");
    assert_eq!(
        d.prompts_received().len(),
        1,
        "no resume after an authentication failure: {:?}",
        d.prompts_received()
    );
    assert!(
        d.aws.progress("provider-retry").is_empty(),
        "{:?}",
        d.aws.progress("provider-retry")
    );
    assert!(
        d.aws.progress("provider-switch").is_empty(),
        "no switch: every route signs with the same credentials: {:?}",
        d.aws.progress("provider-switch")
    );
    assert!(d.model_switches().is_empty(), "{:?}", d.model_switches());
}

/// The stop digest `n` of the run, as stored in the bucket.
fn stop_digest(d: &Direct, n: u32) -> Value {
    let bytes = d
        .aws
        .get(&harness_protocol::direct::s3::stop_digest_key(
            direct_support::RUN,
            n,
        ))
        .unwrap_or_else(|| panic!("no stop digest {n} in the bucket"));
    serde_json::from_slice(&bytes).unwrap()
}

/// Row 295-4 (phase 2 of the recovery ladder): "the `phase` and `errorName` members stored". The provider's structure that the engine
/// sends with a failed prompt (fork patch 0009: `errorName`, `statusCode`, `phase`, `isRetryable`) is read to classify the try and then
/// lost: the summary keeps the name of the last stop only, and the digest of the stop, which the analyzer of the ladder reads, none.
/// The stop digest now names the provider error that ended the stage: the JSON-RPC code, the name, the status, the phase, the retry flag
/// and the class agentd gave it. A stop with no provider error has no such member.
#[tokio::test(flavor = "multi_thread")]
async fn i277_the_stop_digest_names_the_provider_error_its_name_phase_and_status() {
    let fake = json!({
        "work_ms": 5,
        "repeat": 6,
        "error": {
            "message": "Internal error: ThrottlingException: Too many requests, please wait",
            "data": {
                "errorName": "ThrottlingException",
                "statusCode": 429,
                "isRetryable": true,
                "phase": "stream",
                "message": "Too many requests, please wait"
            }
        }
    });
    let d = run_fake(&fake, Vec::new(), &[]).await;
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedProviderError, "{s:?}");
    assert_eq!(
        s.attempts.len(),
        4,
        "the prompt and three resumes: {:?}",
        s.attempts
    );
    let digest = stop_digest(&d, 1);
    let e = &digest["providerError"];
    assert_eq!(e["code"], -32603, "{digest}");
    assert_eq!(e["errorName"], "ThrottlingException", "{digest}");
    assert_eq!(e["statusCode"], 429, "{digest}");
    assert_eq!(e["phase"], "stream", "{digest}");
    assert_eq!(e["isRetryable"], true, "{digest}");
    assert_eq!(e["retryClass"], "transient", "{digest}");
    // A run that ends without a provider error has no member of it.
    let done = run_fake(
        &json!({"work_ms": 5, "write": {"path": "work.txt", "text": "changed"}}),
        Vec::new(),
        &[],
    )
    .await;
    assert_eq!(done.summary().outcome, DirectOutcome::ReportedDone);
    let quiet = stop_digest(&done, 1);
    assert!(quiet.get("providerError").is_none(), "{quiet}");
}

/// A key ID built at run time, so no key-shaped literal sits in the repository.
fn key_id() -> String {
    format!("{}{}", "ASIA", "TESTKEYTESTKEY12")
}

/// Row 295-3 (phase 2 of the recovery ladder): "the stderr tail stored". The engine's error output reached only the digest of a fresh
/// session; the digest of a stop, written at every stop, held none of it. The stop digest now keeps the redacted end of that output
/// (`stderrTail`), without the lines of the harness's own plugin, so a reader of a stop sees the engine's last words beside its error.
#[tokio::test(flavor = "multi_thread")]
async fn i277_the_stop_digest_keeps_the_tail_of_the_engine_error_output() {
    let key = key_id();
    let lines = format!(
        "engine: provider request failed|engine: retrying with key {key}|engine: FINAL-WORDS 503 from bedrock"
    );
    let fake = json!({
        "work_ms": 5,
        "repeat": 6,
        "error": {
            "message": "Internal error: ServiceUnavailableException: the service is unavailable",
            "data": {"errorName": "ServiceUnavailableException", "statusCode": 503, "isRetryable": true}
        }
    });
    let d = run_fake(&fake, Vec::new(), &[("WRAP_STDERR_LINES", lines)]).await;
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedProviderError);
    let digest = stop_digest(&d, 1);
    let tail = digest["stderrTail"]
        .as_str()
        .unwrap_or_else(|| panic!("the stop digest has no stderrTail: {digest}"));
    assert!(
        tail.contains("engine: FINAL-WORDS 503 from bedrock"),
        "{tail}"
    );
    assert!(tail.contains("engine: provider request failed"), "{tail}");
    assert!(
        !tail.contains(&key),
        "the tail is redacted as the rest of the digest: {tail}"
    );
    // A run whose engine wrote nothing to its error output has no tail.
    let done = run_fake(
        &json!({"work_ms": 5, "write": {"path": "work.txt", "text": "changed"}}),
        Vec::new(),
        &[],
    )
    .await;
    let quiet = stop_digest(&done, 1);
    assert!(quiet.get("stderrTail").is_none(), "{quiet}");
}

/// Review of row 295-3: the host reads only the end of the engine's error log (`STDERR_WINDOW_BYTES` of `harness_core::engine_diagnostic`),
/// so a log longer than that is cut in the middle of a line. The stop digest keeps whole lines: a line the read cut is left out.
#[tokio::test(flavor = "multi_thread")]
async fn i277_a_long_error_log_gives_the_stop_digest_whole_lines_only() {
    // 300 lines of 33 bytes with their line end (9,900 bytes, more than twice the window); 4,096 is no multiple of 33, so the read starts
    // inside a line.
    let lines: Vec<String> = (0..300)
        .map(|i| format!("engine: line {i:04} padding paddin"))
        .collect();
    let fake = json!({
        "work_ms": 5,
        "repeat": 6,
        "error": {"message": "Internal error: ServiceUnavailableException", "data": {"statusCode": 503}}
    });
    let d = run_fake(&fake, Vec::new(), &[("WRAP_STDERR_LINES", lines.join("|"))]).await;
    let digest = stop_digest(&d, 1);
    let tail = digest["stderrTail"]
        .as_str()
        .unwrap_or_else(|| panic!("no stderrTail: {digest}"));
    assert!(tail.ends_with("engine: line 0299 padding paddin"), "{tail}");
    for l in tail.lines() {
        assert!(lines.iter().any(|w| w == l), "a cut line is kept: {l:?}");
    }
}
