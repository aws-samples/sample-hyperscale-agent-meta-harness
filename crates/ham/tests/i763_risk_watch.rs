//! Issue 763: `ham risk record` and `ham risk calibration` as a script runs them, and the decisions in `ham watch`, against the stand-in
//! service (the real control-api handler over an in-memory store). `ham risk record` sends one POST of `/v1/runs/{runId}/decision` with a
//! `decisionId` it mints once and repeats on a retry; a stage that predates the route is told as `stage-predates-risk-decisions` with one
//! sentence that names `setup.sh --update`. `ham watch <runId> --once` prints one line per decision after the status line, and `--json`
//! carries `riskDecisions` as the detail holds it; a run with no decision prints and carries nothing new. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham_env, json_lines, new_run, text};
use serde_json::Value;
use std::process::Output;
use support::Fake;

const PROMPT: &str = "Risk-decision-run";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

async fn ham(h: &Home, args: &[&str]) -> Output {
    ham_env(h, args, &[]).await
}

/// A run of the caller with the risk report its delivery wrote.
async fn reported(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, &format!("{PROMPT}-{label}")).await;
    fake.mem.put_object(
        &format!("runs/{run}/deliverable/risk.json"),
        serde_json::json!({"runId": run, "headSha": HEAD, "disposition": "human-led"})
            .to_string()
            .into_bytes(),
    );
    run
}

fn decision_posts(fake: &Fake, run: &str) -> Vec<support::Seen> {
    fake.mem
        .seen()
        .into_iter()
        .filter(|s| s.method == "POST" && s.path == format!("/v1/runs/{run}/decision"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_record_sends_one_post_and_json_prints_the_answer() {
    let fake = Fake::start().await;
    let run = reported(&fake, "json").await;
    let h = home::home(&fake, "i763-record");
    let o = ham(&h, &["risk", "record", &run, "accept", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines = json_lines(&o);
    assert_eq!(lines.len(), 1, "{}", said(&o));
    assert_eq!(lines[0]["runId"], run.as_str());
    assert_eq!(lines[0]["recorded"], true);
    assert_eq!(lines[0]["decision"]["decision"], "accept");
    assert_eq!(lines[0]["decision"]["reportDisposition"], "human-led");
    let posts = decision_posts(&fake, &run);
    assert_eq!(posts.len(), 1, "one POST");
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    let id = body["decisionId"].as_str().unwrap();
    assert!(harness_protocol::common::is_ulid(id), "{body}");
    assert_eq!(body["decision"], "accept");
    // The text form names the word and that it was recorded.
    let o = ham(
        &h,
        &[
            "risk",
            "record",
            &run,
            "override",
            "--reason",
            "a protected flow",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        text(&o.stdout).contains("risk decision: override by "),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_a_retry_repeats_the_decision_id_and_is_recorded_once() {
    let fake = Fake::start().await;
    let run = reported(&fake, "retry").await;
    let h = home::home(&fake, "i763-retry");
    fake.faults
        .risk_decision_drop_after_commit
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let o = ham(&h, &["risk", "record", &run, "accept", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let posts = decision_posts(&fake, &run);
    assert_eq!(
        posts.len(),
        2,
        "the answer was lost once and the POST retried"
    );
    let ids: Vec<Value> = posts
        .iter()
        .map(|p| serde_json::from_slice::<Value>(&p.body).unwrap()["decisionId"].clone())
        .collect();
    assert_eq!(ids[0], ids[1], "the retry repeats the decisionId");
    assert_eq!(json_lines(&o)[0]["recorded"], false, "{}", said(&o));
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let lines = json_lines(&o);
    let listed = lines[0]["run"]["riskDecisions"]["decisions"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(listed, 1, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_a_stage_without_the_route_is_told_to_update_and_a_missing_reason_sends_nothing() {
    let fake = Fake::start().await;
    let run = reported(&fake, "old").await;
    let h = home::home(&fake, "i763-old");
    fake.faults
        .risk_decision_missing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let o = ham(&h, &["risk", "record", &run, "accept", "--json"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap_or(Value::Null);
    assert_eq!(
        err["error"]["code"],
        "stage-predates-risk-decisions",
        "{}",
        said(&o)
    );
    let o = ham(&h, &["risk", "record", &run, "accept"]).await;
    assert!(
        text(&o.stderr).contains("setup.sh --update"),
        "{}",
        said(&o)
    );
    let before = decision_posts(&fake, &run).len();
    let o = ham(&h, &["risk", "record", &run, "override"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(
        text(&o.stderr).contains("a reason is required for an override or a revert"),
        "{}",
        said(&o)
    );
    assert_eq!(
        decision_posts(&fake, &run).len(),
        before,
        "no call was made"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_calibration_prints_the_counts_and_the_gate_line() {
    let fake = Fake::start().await;
    let run = reported(&fake, "cal").await;
    let h = home::home(&fake, "i763-cal");
    let o = ham(&h, &["risk", "record", &run, "accept"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let o = ham(&h, &["risk", "calibration"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = text(&o.stdout);
    assert!(
        out.contains("with a risk decision 1: 1 accept, 0 override, 0 revert"),
        "{}",
        said(&o)
    );
    assert!(out.contains("agreement: 100%"), "{}", said(&o));
    assert!(out.contains("activation gate: not set"), "{}", said(&o));
    std::fs::write(
        h.config.join("ham/config.toml"),
        format!(
            "{}configVersion = 1\n[risk]\ngate_min_cases = 1\ngate_min_agreement_percent = 90\n",
            std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()
        ),
    )
    .unwrap();
    let o = ham(&h, &["risk", "calibration"]).await;
    assert!(
        text(&o.stdout).contains("activation gate: met"),
        "{}",
        said(&o)
    );
    let o = ham(&h, &["risk", "calibration", "--json"]).await;
    let v = &json_lines(&o)[0];
    assert_eq!(
        (v["cases"].clone(), v["agreed"].clone()),
        (1.into(), 1.into()),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_watch_once_prints_the_decision_lines_and_json_carries_them() {
    let fake = Fake::start().await;
    let run = reported(&fake, "watch").await;
    let h = home::home(&fake, "i763-watch");
    for args in [
        vec!["risk", "record", run.as_str(), "accept"],
        vec![
            "risk",
            "record",
            run.as_str(),
            "override",
            "--reason",
            "a protected flow",
        ],
    ] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{}", said(&o));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    let risk: Vec<&&str> = lines
        .iter()
        .filter(|l| l.starts_with("risk decision: "))
        .collect();
    assert_eq!(risk.len(), 2, "{}", said(&o));
    assert!(
        risk[0].starts_with("risk decision: override by "),
        "newest first: {}",
        said(&o)
    );
    assert!(
        risk[0].ends_with("(report: human-led): a protected flow"),
        "{}",
        said(&o)
    );
    assert!(
        risk[1].starts_with("risk decision: accept by "),
        "{}",
        said(&o)
    );
    assert!(
        !lines[0].starts_with("risk decision"),
        "the status line comes first: {}",
        said(&o)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v = &json_lines(&o)[0]["run"]["riskDecisions"];
    assert_eq!(v["decisions"].as_array().unwrap().len(), 2, "{}", said(&o));
    assert_eq!(v["decisions"][0]["decision"], "override");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_a_run_with_no_decision_prints_and_carries_nothing_new() {
    let fake = Fake::start().await;
    let run = reported(&fake, "none").await;
    let h = home::home(&fake, "i763-none");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    assert!(!text(&o.stdout).contains("risk decision"), "{}", said(&o));
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let lines = json_lines(&o);
    assert!(
        lines[0]["run"].get("riskDecisions").is_none(),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i763_the_final_card_of_a_followed_watch_names_the_newest_decision() {
    let fake = Fake::start().await;
    let run = reported(&fake, "card").await;
    let h = home::home(&fake, "i763-card");
    for args in [
        vec!["risk", "record", run.as_str(), "accept"],
        vec![
            "risk",
            "record",
            run.as_str(),
            "revert",
            "--reason",
            "hotfixed",
        ],
    ] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{}", said(&o));
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    fake.mem.complete_run(&run, true);
    let o = ham(&h, &["watch", &run, "--no-download"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let out = text(&o.stdout);
    let risk: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with("risk decision: "))
        .collect();
    assert_eq!(
        risk.len(),
        1,
        "the card names the newest only: {}",
        said(&o)
    );
    assert!(
        risk[0].starts_with("risk decision: revert by "),
        "{}",
        said(&o)
    );
    assert!(risk[0].ends_with(": hotfixed"), "{}", said(&o));
}
