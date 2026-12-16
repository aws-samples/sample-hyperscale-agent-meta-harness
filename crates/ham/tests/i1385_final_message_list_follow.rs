//! Issue 1385: a script finds the engine's final message from the list and from the follow, the rest of issue 1366. A row of
//! `ham runs --json` that reads the phase `delivered` carries `finalMessageFrom`, the command that reads the message
//! (`ham watch <runId> --once --json`), built from the row alone, so the list asks for no head. The last line of a followed
//! `ham watch <runId> --json` of a run that delivered carries `run.finalMessage`, the member `--once` gives, from one head read; no earlier
//! line carries it, a follow of a run with no delivery reads no head, and a head read that fails leaves the member out, warns on stderr
//! and keeps the exit code. The run ids are made up.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::cli::run_json;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::watch::{WatchOptions, exit_of, watch, watch_once};
use ham_core::run_index::RunRow;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::direct::s3 as direct_s3;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

/// Made-up run ids in the form of a real one.
const DONE: &str = "01K6A0000000000000000000F1";
const STALLED: &str = "01K6A0000000000000000000F2";
const PAUSED: &str = "01K6A0000000000000000000F3";
const ACTIVE: &str = "01K6A0000000000000000000F4";
const HELD: &str = "01K6A0000000000000000000F5";
const BLOCKED: &str = "01K6A0000000000000000000F6";
const CLEARED: &str = "01K6A0000000000000000000F7";
const BEFORE: &str = "01K6A0000000000000000000F8";

fn summary(run: &str, status: &str, phase: &str, extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": run, "status": status, "phase": phase, "target": {"mode": "s3-only"},
        "createdAt": "2026-12-14T09:00:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn row(run: &str, status: &str, phase: &str, extra: Value) -> RunRow {
    RunRow::new(summary(run, status, phase, extra), None)
}

fn pointer(run: &str) -> String {
    format!("ham watch {run} --once --json")
}

#[test]
fn i1385_only_a_delivered_row_names_where_its_final_message_is() {
    let rows = [
        row(DONE, "complete", "delivering", json!({})),
        row(STALLED, "stalled", "delivering", json!({})),
        row(PAUSED, "paused", "delivering", json!({})),
        row(ACTIVE, "active", "delivering", json!({})),
        row(
            HELD,
            "active",
            "planning",
            json!({"startWhen": {"afterRun": BEFORE}}),
        ),
        row(BLOCKED, "blocked", "delivering", json!({})),
        row(CLEARED, "cleared", "delivering", json!({})),
    ];
    let mut named = Vec::new();
    for r in &rows {
        let v = run_json(r);
        let id = r.summary.run_id.clone();
        match v.get("finalMessageFrom") {
            Some(from) => {
                assert_eq!(v["phase"], "delivered", "{v}");
                assert_eq!(from, &json!(pointer(&id)), "{v}");
                named.push(id);
            }
            None => assert_ne!(v["phase"], "delivered", "{v}"),
        }
    }
    assert_eq!(
        named,
        [DONE, STALLED, PAUSED],
        "the delivered rows, and only they, carry finalMessageFrom"
    );
    // A row with no delivery keeps its members: the stored summary and the listed phase, nothing more.
    for r in &rows[3..] {
        let v = run_json(r);
        let mut keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        let stored = serde_json::to_value(&r.summary).unwrap();
        let mut want: Vec<&String> = stored.as_object().unwrap().keys().collect();
        let phase = "phase".to_string();
        if !want.contains(&&phase) {
            want.push(&phase);
        }
        keys.sort();
        want.sort();
        assert_eq!(keys, want, "{v}");
    }
}

#[test]
fn i1385_a_row_whose_run_id_is_not_plain_carries_no_member() {
    let plain = run_json(&row(DONE, "complete", "delivering", json!({})));
    assert_eq!(plain["finalMessageFrom"], json!(pointer(DONE)), "{plain}");
    for id in [
        format!("{DONE} --backend spare"),
        format!("{DONE}\u{1b}[2J"),
        format!("{DONE}/x"),
        String::new(),
    ] {
        let v = run_json(&row(&id, "complete", "delivering", json!({})));
        assert_eq!(v["phase"], "delivered", "{v}");
        assert!(v.get("finalMessageFrom").is_none(), "{id:?}: {v}");
    }
}

// ---- the stand-in stage --------------------------------------------------------------------------------------------------------------

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
}

/// A full commit id, made at run time.
fn head() -> String {
    "7c1e".repeat(10)
}

async fn start(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    let idem: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    api(fake)
        .start_direct_run(&req, &format!("k-{idem}"))
        .await
        .unwrap()
        .run_id
}

fn bundle(run: &str) -> Vec<u8> {
    let mut b = format!(
        "# v2 git bundle\n{} refs/heads/harness/{run}\n\nPACK",
        head()
    )
    .into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    b
}

/// The Run item of `run` as run-session's `finalize` leaves it: `status` in the phase `delivering`.
fn store_end(fake: &Fake, run: &str, status: GoalStatus) {
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g.runs.get_mut(run).unwrap();
    item.status = status;
    item.phase = GoalPhase::Delivering;
}

/// A run that delivered its zip and pull request, with `message` as the engine's final message in its evidence. `bundle_kept` false
/// leaves the verified bundle out, so the head route answers 409 `no-delivered-head`.
async fn delivered(fake: &Fake, prompt: &str, message: &str, bundle_kept: bool) -> String {
    let run = start(fake, prompt).await;
    fake.mem.complete_run(&run, true);
    store_end(fake, &run, GoalStatus::Complete);
    if bundle_kept {
        fake.mem
            .put_object(&s3::verified_bundle_key(&run), bundle(&run));
    }
    fake.mem.put_object(
        &direct_s3::evidence_key(&run),
        json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
               "headSource": "final", "headSha": head(), "baseSha": null, "failure": null,
               "summary": {"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done",
                           "clineMessage": message, "rules": []}})
        .to_string()
        .into_bytes(),
    );
    run
}

/// A run that delivered nothing: blocked, with its end record.
async fn blocked(fake: &Fake, prompt: &str) -> String {
    let run = start(fake, prompt).await;
    fake.mem
        .block_direct_run(&run, "the session ended before any work was saved", None);
    store_end(fake, &run, GoalStatus::Blocked);
    run
}

/// The head reads the stand-in served for `run`.
fn head_reads(fake: &Fake, run: &str) -> usize {
    let path = format!("/v1/runs/{run}/head");
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path == path)
        .count()
}

/// Every head read the stand-in served.
fn all_head_reads(fake: &Fake) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| {
            s.method == "GET" && s.path.starts_with("/v1/runs/") && s.path.ends_with("/head")
        })
        .count()
}

/// The one JSON line of `ham watch <run> --once --json`, read in process.
async fn once_json(fake: &Fake, run: &str) -> Value {
    let mut out = Vec::new();
    watch_once(&api(fake), run, true, &mut out).await.unwrap();
    serde_json::from_slice(&out).unwrap()
}

/// A followed `ham watch <run> --json` without the download, read in process: its JSON lines, its stderr and its exit code.
async fn follow_json(fake: &Fake, run: &str) -> (Vec<Value>, String, i32) {
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = watch(&api(fake), run, &opts, &mut out, &mut err)
        .await
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (lines, String::from_utf8(err).unwrap(), exit_of(&done.view))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1385_runs_json_names_the_command_of_a_delivered_run_and_reads_no_head() {
    let fake = Fake::start().await;
    let message = "calc.py adds percent_change; its tests pass.";
    let run = delivered(&fake, "Deliver a list row", message, true).await;
    let active = start(&fake, "Work on a list row").await;
    let h = home::home(&fake, "i1385-runs-json");
    let o = home::ham(&h, &["runs", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", home::text(&o.stderr));
    let v: Value = serde_json::from_str(home::text(&o.stdout).trim()).unwrap();
    let runs = v["runs"].as_array().unwrap();
    let of = |id: &str| runs.iter().find(|r| r["runId"] == id).unwrap().clone();
    let row = of(&run);
    assert_eq!(row["phase"], "delivered", "{row}");
    assert_eq!(row["finalMessageFrom"], json!(pointer(&run)), "{row}");
    assert!(of(&active).get("finalMessageFrom").is_none(), "{v}");
    assert_eq!(all_head_reads(&fake), 0, "the list asks for no head");
    // The command the row names gives the message.
    let from = row["finalMessageFrom"].as_str().unwrap();
    let words: Vec<&str> = from.split(' ').collect();
    assert_eq!(words[0], "ham");
    let o = home::ham(&h, &words[1..]).await;
    let line: Value = serde_json::from_str(home::text(&o.stdout).trim()).unwrap();
    assert_eq!(
        line["run"]["finalMessage"]["text"],
        json!(message),
        "{line}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1385_the_last_line_of_a_followed_watch_carries_the_final_message_of_once() {
    let fake = Fake::start().await;
    let message = "textstats.py counts words; the suite passes.";
    let run = delivered(&fake, "Deliver a followed run", message, true).await;
    let (lines, err, code) = follow_json(&fake, &run).await;
    assert_eq!(head_reads(&fake, &run), 1, "one head read in the follow");
    assert_eq!(code, 0, "a complete run");
    assert!(err.is_empty(), "{err}");
    let (last, earlier) = lines.split_last().unwrap();
    assert!(!earlier.is_empty(), "{lines:?}");
    assert_eq!(last["exitCode"], json!(0), "{last}");
    for l in earlier {
        assert!(l["run"].get("finalMessage").is_none(), "{l}");
    }
    let once = once_json(&fake, &run).await;
    assert!(once["run"]["finalMessage"].is_object(), "{once}");
    assert_eq!(
        last["run"]["finalMessage"], once["run"]["finalMessage"],
        "{last}"
    );
    assert_eq!(
        last["run"]["finalMessage"]["text"],
        json!(message),
        "{last}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1385_only_a_follow_of_a_delivered_run_reads_the_head() {
    let fake = Fake::start().await;
    let stopped = blocked(&fake, "Deliver nothing").await;
    let (lines, err, code) = follow_json(&fake, &stopped).await;
    assert_eq!(code, 12, "a blocked run: {lines:?}");
    assert!(err.is_empty(), "{err}");
    assert_eq!(head_reads(&fake, &stopped), 0, "a run with no delivery");
    for l in &lines {
        assert!(l["run"].get("finalMessage").is_none(), "{l}");
    }
    let run = delivered(&fake, "Deliver beside it", "all done", true).await;
    let (lines, _, _) = follow_json(&fake, &run).await;
    assert_eq!(head_reads(&fake, &run), 1, "{lines:?}");
    assert_eq!(
        lines.last().unwrap()["run"]["finalMessage"]["text"],
        json!("all done")
    );
}

/// Through the binary, for its standard error: a delivered run whose verified bundle is gone, so the head route answers 409.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1385_a_follow_whose_head_read_fails_keeps_its_last_line_and_exit_code() {
    let fake = Fake::start().await;
    let run = delivered(&fake, "Deliver with no bundle", "all done", false).await;
    let h = home::home(&fake, "i1385-follow-head-fails");
    let o = home::ham(&h, &["watch", &run, "--json", "--no-download"]).await;
    let stdout = home::text(&o.stdout);
    let stderr = home::text(&o.stderr);
    assert_eq!(
        o.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let lines = home::json_lines(&o);
    let last = lines.last().unwrap();
    assert_eq!(last["exitCode"], json!(0), "{last}");
    assert_eq!(last["run"]["status"], "complete", "{last}");
    assert!(last["run"].get("finalMessage").is_none(), "{last}");
    assert_eq!(head_reads(&fake, &run), 1, "the head was asked once");
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.starts_with("ham: reading the final message: "))
            .count(),
        1,
        "stderr: {stderr}"
    );
}
