//! Issue 1354 (protocol 1.90.0): the check hold at a run's last seal. Whole runs of the REAL message module in the real driver against the
//! fake engine with the measured behaviour of the pinned engine (`FAKE_ACP_CLINE=1`), the server model `MemoryStore` as the control plane.
//!
//! * With `checkWaitS` the last seal holds: the run saves a copy of its candidate head first and names it in a `turn.progress` event of kind
//!   `check-wait` (head, hold, copy, waitS, until). Without it no hold opens and the run ends as on the base.
//! * A failed result for the candidate is sent to the engine as a prompt (the text, then a fenced block of the round, head, failing tests and
//!   uncovered lines, never a log reference); the next last seal holds again with a new head.
//! * A passed result for the candidate releases the hold; the run delivers that head and makes no second commit.
//! * A passed result for another head, or before any hold, does not release; it is taken and recorded `stale`.
//! * An ordinary message during the hold is a prompt, as at any seal.
//! * The hold ends at its bound with `no-result` and the run delivers with `summary.check.state` none; the user's cancel during a hold is
//!   final. The hold is no silence: a run held longer than its silence limit still delivers on a pass.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{Message, Mode, State};
use direct_messages_world::*;
use harness_protocol::direct::DirectCheckState;
use serde_json::{Value, json};
use std::time::Duration;

const OTHER_HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A world on the fake engine whose work turn writes `work.txt`, with the hold of `hold_s` seconds (`None`: no hold) and the silence
/// limit `silence_s`.
async fn world(hold_s: Option<u32>, silence_s: Option<u32>) -> World {
    let mut extra = json!({});
    if let Some(s) = hold_s {
        extra["checkWaitS"] = json!(s);
    }
    World::start_scenario_opts(
        direct_support::Opts {
            prompt: directive(r#"{"work_ms": 200, "say": "DONE: the work is finished."}"#),
            engine_env: env(&[("FAKE_ACP_CLINE_WORK_MS", "200")]),
            edit_cfg: cfg(),
            timeout_s: 900,
            check_wait_s: hold_s,
            provider_silence_s: silence_s,
            request_extra: Some(extra),
            ..direct_support::Opts::default()
        },
        quick(),
        &pid_dir(),
    )
    .await
}

/// The `check-wait` events so far.
fn holds(w: &World) -> Vec<Value> {
    w.d.aws
        .progress("check-wait")
        .into_iter()
        .map(|(_, v)| v)
        .collect()
}

/// The `check-result` events so far.
fn results(w: &World) -> Vec<Value> {
    w.d.aws
        .progress("check-result")
        .into_iter()
        .map(|(_, v)| v)
        .collect()
}

/// The text of a message that carries a check result, written for the current session, with the check in the store's own record.
fn check_message(id: &str, text: &str, epoch: String) -> Message {
    Message {
        id: id.into(),
        text: text.into(),
        mode: Mode::Next,
        epoch,
        seq: 0,
    }
}

fn check(head: &str, outcome: &str) -> harness_protocol::messages::CheckResult {
    serde_json::from_value(json!({"roundId": "R-17", "headSha": head, "outcome": outcome,
        "failingTests": ["tests/test_calc.py::test_percent"], "uncoveredLines": ["calc.py:12-14"], "logRefs": ["private-log-17"]}))
    .unwrap()
}

/// Waits for the `n`-th hold and returns its event.
async fn nth_hold(w: &World, n: usize) -> Value {
    w.until(&format!("hold {n}"), 120, |w| holds(w).len() >= n)
        .await;
    holds(w)[n - 1].clone()
}

/// The commit the uploaded bundle names, read with git from the bundle itself.
fn bundle_head(w: &World) -> String {
    let file = w.d.bundle_file().expect("the run uploaded its bundle");
    let out = std::process::Command::new("git")
        .args(["bundle", "list-heads"])
        .arg(&file)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find(|l| l.contains("refs/heads/"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_default()
        .to_string()
}

/// Guard: a run whose request names no hold ends at its seal as on the base: no hold, no check event, no `check` in its summary.
#[tokio::test(flavor = "multi_thread")]
async fn i1354_no_hold_opens_without_check_wait_s() {
    let w = world(None, None).await;
    let run = w.run();
    w.pump();
    let _ = run.await.unwrap();
    assert!(holds(&w).is_empty() && results(&w).is_empty());
    assert!(w.d.summary().check.is_none());
    assert!(!w.store.admission_open(), "the seal closed admission");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_the_hold_saves_a_copy_and_names_its_head_and_a_pass_for_it_is_delivered() {
    let w = world(Some(600), None).await;
    let run = w.run();
    w.pump();
    let hold = nth_hold(&w, 1).await;
    let head = hold["headSha"]
        .as_str()
        .expect("TRIGGER: the hold names its head")
        .to_string();
    assert_eq!(head.len(), 40, "{hold}");
    assert_eq!(hold["hold"], 1);
    assert_eq!(hold["waitS"], 600);
    assert!(hold["until"].as_str().unwrap().ends_with('Z'), "{hold}");
    // The copy the hold names holds exactly that head: `ham pull <runId> --snapshot` downloads it.
    let copy = hold["copy"].as_u64().unwrap();
    let saved: Vec<Value> =
        w.d.events_of(harness_protocol::envelope::EventType::TurnProgress)
            .into_iter()
            .filter_map(|v| v.get("savedCopy").cloned())
            .collect();
    assert!(
        saved
            .iter()
            .any(|s| s["count"].as_u64() == Some(copy) && s["headSha"] == head.as_str()),
        "the copy {copy} with head {head}: {saved:?}"
    );
    // Admission stays open while the run holds.
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            check_message("m1", "Round R-17 passed.", epoch),
            check(&head, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let r = results(&w);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(
        (r[0]["taken"].as_str(), r[0]["headSha"].as_str()),
        (Some("released"), Some(head.as_str()))
    );
    assert!(
        r[0].get("logRefs").is_none() && !r[0].to_string().contains("private-log"),
        "{}",
        r[0]
    );
    // The message was taken as the result: delivered with no turn, and no prompt went out for it.
    assert_eq!(
        w.store.state("m1"),
        Some(State::Delivered { turn: 0 }),
        "{:?}",
        w.store.calls()
    );
    assert!(
        w.d.prompts_received()
            .iter()
            .all(|p| !p.contains("Round R-17")),
        "{:?}",
        w.d.prompts_received()
    );
    // The delivered head is the head the hold named: no second commit.
    let s = w.d.summary();
    assert_eq!(s.git.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(bundle_head(&w), head);
    let c = s.check.expect("the summary names the check");
    assert_eq!(
        (c.head_sha.as_str(), c.state, c.round_id.as_deref(), c.holds),
        (head.as_str(), DirectCheckState::Passed, Some("R-17"), 1)
    );
    assert_eq!(c.message_id.as_deref(), Some("m1"));
    assert!(!w.store.admission_open());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_fail_for_the_candidate_becomes_a_prompt_and_the_next_hold_names_a_new_head() {
    let w = world(Some(600), None).await;
    let run = w.run();
    w.pump();
    let first = nth_hold(&w, 1).await["headSha"]
        .as_str()
        .unwrap()
        .to_string();
    let epoch = w.epoch().await;
    let text = format!(
        "Round R-17 failed on the head. @fake{}",
        json!({"write": {"path": "fix.txt", "text": "fixed"}})
    );
    w.store
        .accept_with_check(
            check_message("m1", &text, epoch.clone()),
            check(&first, "failed"),
        )
        .unwrap();
    let second = nth_hold(&w, 2).await;
    let second_head = second["headSha"].as_str().unwrap().to_string();
    assert_ne!(second_head, first, "the work changed the head");
    assert_eq!(second["hold"], 2);
    // The prompt: the text, then the fenced block, never the log reference.
    let p = w.d.prompts_received();
    let prompt = p
        .iter()
        .find(|p| p.starts_with("Round R-17 failed"))
        .expect("TRIGGER: the fail went out as a prompt");
    for words in [
        "```",
        "round: R-17",
        &format!("head: {first}"),
        "tests/test_calc.py::test_percent",
        "calc.py:12-14",
    ] {
        assert!(prompt.contains(words), "{words:?} is not in: {prompt}");
    }
    assert!(!prompt.contains("private-log"), "{prompt}");
    let r = results(&w);
    assert_eq!(r[0]["taken"], "returned-to-work", "{r:?}");
    assert!(
        matches!(w.store.state("m1"), Some(State::Delivered { turn }) if turn > 0),
        "{:?}",
        w.store.state("m1")
    );
    // A pass for the new head releases.
    w.store
        .accept_with_check(
            check_message("m2", "Round R-18 passed.", epoch),
            check(&second_head, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let c = w.d.summary().check.unwrap();
    assert_eq!(
        (c.state, c.head_sha.as_str(), c.holds),
        (DirectCheckState::Passed, second_head.as_str(), 2)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_pass_for_another_head_does_not_release_and_the_bound_delivers_with_no_result() {
    let w = world(Some(4), None).await;
    let run = w.run();
    w.pump();
    let head = nth_hold(&w, 1).await["headSha"]
        .as_str()
        .unwrap()
        .to_string();
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            check_message("m1", "Round R-9 passed.", epoch),
            check(OTHER_HEAD, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let r = results(&w);
    let taken: Vec<&str> = r.iter().filter_map(|v| v["taken"].as_str()).collect();
    assert_eq!(taken, ["stale", "no-result"], "TRIGGER: {r:?}");
    assert_eq!(w.store.state("m1"), Some(State::Delivered { turn: 0 }));
    let c = w.d.summary().check.unwrap();
    assert_eq!(
        (c.state, c.head_sha.as_str(), c.round_id.as_deref()),
        (DirectCheckState::None, head.as_str(), None)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_an_ordinary_message_during_the_hold_is_a_prompt_and_the_next_hold_names_a_new_head()
{
    let w = world(Some(600), None).await;
    let run = w.run();
    w.pump();
    let first = nth_hold(&w, 1).await["headSha"]
        .as_str()
        .unwrap()
        .to_string();
    let epoch = w.epoch().await;
    let text = format!(
        "Also add a README. @fake{}",
        json!({"write": {"path": "README.md", "text": "hello"}})
    );
    w.store
        .accept(check_message("m1", &text, epoch.clone()))
        .unwrap();
    let second = nth_hold(&w, 2).await["headSha"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(second, first);
    assert!(
        w.d.prompts_received()
            .iter()
            .any(|p| p.starts_with("Also add a README"))
    );
    w.canceller.cancel();
    let _ = run.await.unwrap();
    // The cancel during the hold is final: the run ends as the user's stop and no further prompt went out.
    let s = w.d.summary();
    assert_eq!(
        s.outcome,
        harness_protocol::direct::DirectOutcome::StoppedByUser,
        "{s:?}"
    );
    assert!(!w.store.admission_open());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_hold_longer_than_the_silence_limit_still_delivers_on_a_pass() {
    let w = world(Some(600), Some(2)).await;
    let run = w.run();
    w.pump();
    let head = nth_hold(&w, 1).await["headSha"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::sleep(Duration::from_secs(5)).await;
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            check_message("m1", "Round R-17 passed.", epoch),
            check(&head, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let s = w.d.summary();
    assert_eq!(
        s.outcome,
        harness_protocol::direct::DirectOutcome::ReportedDone,
        "{s:?}"
    );
    assert_eq!(s.check.unwrap().state, DirectCheckState::Passed);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1354_a_pass_sent_before_any_hold_does_not_release_a_later_one() {
    let w = world(Some(4), None).await;
    let run = w.run();
    w.pump();
    let epoch = w.epoch().await;
    w.store
        .accept_with_check(
            check_message("m0", "An early pass.", epoch),
            check(OTHER_HEAD, "passed"),
        )
        .unwrap();
    let _ = run.await.unwrap();
    let taken: Vec<String> = results(&w)
        .iter()
        .filter_map(|v| v["taken"].as_str().map(str::to_string))
        .collect();
    assert!(
        taken.first().is_some_and(|t| t == "stale"),
        "TRIGGER: {taken:?}"
    );
    assert_eq!(taken.last().map(String::as_str), Some("no-result"));
    assert_eq!(w.d.summary().check.unwrap().state, DirectCheckState::None);
}
