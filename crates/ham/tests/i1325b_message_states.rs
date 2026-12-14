//! Issue 1325: a person who sends a message with `ham say` to a running run sees, in `ham watch` and in `ham runs --json`, whether the
//! message is still waiting (accepted), reached the engine (delivered, with its turn) or never went out (never sent, with its reason).
//! Both read the control plane's own record of each message (`GET /v1/runs/{runId}/messages`); `ham watch` also reads the run's notice
//! that the engine never reached a message it took behind its own rounds. A run with no message shows nothing new.
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::EventType;
use harness_protocol::messages::{ClaimResponse, MessageOutcome, SendMessageRequest};
use home::{ham, home, new_run, text};
use message_ledger::Ledger;
use serde_json::{Value, json};
use support::Fake;

const PRINCIPAL: &str = "arn:aws:iam::000000000000:user/test";
const GENERATION: &str = "01M9P0A1B2C3D4E5F6G7H8J9KM";
const EPOCH: &str = "sess-1";
/// Delivered in turn 3.
const M_DELIVERED: &str = "01M9P0B1B2C3D4E5F6G7H8J9KM";
/// Still waiting for the end of the turn.
const M_PENDING: &str = "01M9P0C1B2C3D4E5F6G7H8J9KM";
/// Rejected by the run's end (run-sealed).
const M_SEALED: &str = "01M9P0D1B2C3D4E5F6G7H8J9KM";
/// Delivered, and named by the run's end notice as never reached by the engine.
const M_NOT_READ: &str = "01M9P0E1B2C3D4E5F6G7H8J9KM";
const NOT_READ: &str = "not read; the run ended before this message was reached";

fn ledger(fake: &Fake) -> Ledger<message_ledger::mem::MemTable> {
    Ledger::new(fake.mem.msgs.clone())
}

async fn admit(fake: &Fake, run: &str, id: &str, text: &str) {
    let req: SendMessageRequest =
        serde_json::from_value(json!({"messageId": id, "text": text, "mode": "next"})).unwrap();
    ledger(fake).admit(run, PRINCIPAL, &req).await.unwrap();
}

/// agentd's side: `id` is claimed and its prompt went out in `turn`.
async fn deliver(fake: &Fake, run: &str, id: &str, turn: u32) {
    let l = ledger(fake);
    let claimed = l
        .claim(run, GENERATION, EPOCH, Some(id), 1, false)
        .await
        .unwrap();
    let attempt = match claimed {
        ClaimResponse::Claimed { messages, .. } => messages[0].attempt,
        other => panic!("{other:?}"),
    };
    l.outcome(
        run,
        GENERATION,
        EPOCH,
        id,
        attempt,
        &MessageOutcome::Submitted { turn },
    )
    .await
    .unwrap();
}

/// A working run whose direct agent takes messages and whose session agentd has reported.
async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    ledger(fake)
        .report_session(&run, GENERATION, EPOCH, 1)
        .await
        .unwrap();
    run
}

/// Run A: one message delivered in turn 3, one still waiting.
async fn run_with_a_delivered_and_a_waiting_message(fake: &Fake) -> String {
    let run = working(fake, "i1325b-a").await;
    admit(fake, &run, M_DELIVERED, "also add a README line").await;
    deliver(fake, &run, M_DELIVERED, 3).await;
    admit(fake, &run, M_PENDING, "and name the function").await;
    run
}

/// Run B: the run ended while its message waited; the control plane rejected it (run-sealed).
async fn run_whose_end_rejected_a_message(fake: &Fake) -> String {
    let run = working(fake, "i1325b-b").await;
    admit(fake, &run, M_SEALED, "one more thing").await;
    ledger(fake)
        .close(&run, message_ledger::CloseReason::Finalize)
        .await
        .unwrap();
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    run
}

fn delivered_json() -> Value {
    json!({"messageId": M_DELIVERED, "mode": "next", "state": "delivered", "shown": "delivered", "deliveredTurn": 3,
           "status": "delivered in turn 3"})
}

fn pending_json() -> Value {
    json!({"messageId": M_PENDING, "mode": "next", "state": "pending", "shown": "accepted",
           "status": "accepted: waiting for Cline to finish its turn"})
}

fn sealed_json() -> Value {
    json!({"messageId": M_SEALED, "mode": "next", "state": "rejected", "shown": "never-sent", "reason": "run-sealed",
           "why": "the run was ending",
           "status": "never sent: the run was ending"})
}

/// The lines of `ham watch <run> --once` that name a message.
fn message_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.starts_with("message ")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_ham_watch_shows_a_waiting_message_accepted_and_a_delivered_one_delivered_with_its_turn()
 {
    let fake = Fake::start().await;
    let run = run_with_a_delivered_and_a_waiting_message(&fake).await;
    let h = home(&fake, "i1325b-watch-a");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        message_lines(&out),
        [
            format!("message {M_DELIVERED} delivered in turn 3"),
            format!("message {M_PENDING} accepted: waiting for Cline to finish its turn"),
        ],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        v["run"]["messages"],
        json!([delivered_json(), pending_json()]),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_ham_watch_shows_a_message_the_runs_end_rejected_as_never_sent_with_its_reason() {
    let fake = Fake::start().await;
    let run = run_whose_end_rejected_a_message(&fake).await;
    let h = home(&fake, "i1325b-watch-b");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        message_lines(&out),
        [format!("message {M_SEALED} never sent: the run was ending")],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(v["run"]["messages"], json!([sealed_json()]), "{v}");
}

/// A message the control plane holds as delivered and that the run's end named as never reached by the engine (the engine took it behind
/// its own rounds and its loop ended first) shows as never sent, with the run's sentence as its reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_ham_watch_shows_a_message_the_engine_never_reached_as_never_sent_with_the_runs_reason()
 {
    let fake = Fake::start().await;
    let run = working(&fake, "i1325b-not-read").await;
    admit(&fake, &run, M_NOT_READ, "also add a README line").await;
    deliver(&fake, &run, M_NOT_READ, 2).await;
    fake.mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "message-not-read", "detail": NOT_READ, "messageId": M_NOT_READ}),
    );
    let h = home(&fake, "i1325b-not-read");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        message_lines(&out),
        [format!("message {M_NOT_READ} never sent: {NOT_READ}")],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        v["run"]["messages"],
        json!([{"messageId": M_NOT_READ, "mode": "next", "state": "delivered", "shown": "never-sent", "deliveredTurn": 2,
                "why": NOT_READ, "status": format!("never sent: {NOT_READ}")}]),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_ham_runs_json_carries_the_state_of_each_message_and_nothing_for_a_run_without_one()
{
    let fake = Fake::start().await;
    let a = run_with_a_delivered_and_a_waiting_message(&fake).await;
    let b = run_whose_end_rejected_a_message(&fake).await;
    let c = new_run(&fake, "i1325b-c").await;
    let h = home(&fake, "i1325b-runs");
    let o = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    let row = |id: &str| {
        v["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["runId"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no row of {id}: {v}"))
    };
    assert_eq!(
        row(&a)["messages"],
        json!([delivered_json(), pending_json()]),
        "{v}"
    );
    assert_eq!(row(&b)["messages"], json!([sealed_json()]), "{v}");
    assert!(row(&c).get("messages").is_none(), "{v}");
}

/// A run nobody sent a message to shows nothing new: `ham watch --once` prints its one status line, its JSON view has no `messages`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_a_run_with_no_message_shows_nothing_new_in_ham_watch() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1325b-none").await;
    let h = home(&fake, "i1325b-none");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(message_lines(&out).is_empty(), "{out}");
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert!(v["run"].get("messages").is_none(), "{v}");
}

/// A delivered message the run's end named with `read: unknown` (nothing counted whether the engine reached it) is neither delivered nor
/// never sent: `ham watch` shows that it may not have been read, in the run's own sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325b_ham_watch_shows_a_message_with_no_run_count_as_one_that_may_not_have_been_read() {
    const MAYBE: &str = "may not have been read; the run ended and nothing counted whether the engine reached this message";
    let fake = Fake::start().await;
    let run = working(&fake, "i1325b-maybe").await;
    admit(&fake, &run, M_NOT_READ, "also add a README line").await;
    deliver(&fake, &run, M_NOT_READ, 2).await;
    fake.mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "message-not-read", "detail": MAYBE, "messageId": M_NOT_READ,
               "read": "unknown"}),
    );
    let h = home(&fake, "i1325b-maybe");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        message_lines(&out),
        [format!(
            "message {M_NOT_READ} delivered in turn 2, and {MAYBE}"
        )],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        v["run"]["messages"],
        json!([{"messageId": M_NOT_READ, "mode": "next", "state": "delivered", "shown": "may-have-reached", "deliveredTurn": 2,
                "why": MAYBE, "status": format!("delivered in turn 2, and {MAYBE}")}]),
        "{v}"
    );
}
