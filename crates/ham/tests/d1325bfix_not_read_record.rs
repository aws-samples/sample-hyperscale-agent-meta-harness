//! Review of issue 1325 (finding 2, the client): a message the engine took behind its own round and never reached reads the same in
//! `ham runs --json` and in `ham watch`, from the server's own record. agentd's close marks the record with the outcome `not-read`
//! (protocol 1.87.0): the message stays delivered in its turn and its `detail` holds the run's sentence. Both views show it never sent,
//! with that sentence, also when the run's end notice is not at hand (`ham runs --json` reads no events).
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::messages::{ClaimResponse, MessageOutcome, SendMessageRequest};
use home::{ham, home, new_run, text};
use message_ledger::Ledger;
use serde_json::{Value, json};
use support::Fake;

const PRINCIPAL: &str = "arn:aws:iam::000000000000:user/test";
const GENERATION: &str = "01M9P0A1B2C3D4E5F6G7H8J9KM";
const EPOCH: &str = "sess-1";
const M_NOT_READ: &str = "01M9P0G1B2C3D4E5F6G7H8J9KM";
const NOT_READ: &str = "not read; the run ended before this message was reached";

fn ledger(fake: &Fake) -> Ledger<message_ledger::mem::MemTable> {
    Ledger::new(fake.mem.msgs.clone())
}

/// A working run whose message was claimed, went out in turn 2, and was marked not read by the run's end.
async fn run_with_a_message_not_read(fake: &Fake) -> String {
    let run = new_run(fake, "d1325bfix-not-read").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let l = ledger(fake);
    l.report_session(&run, GENERATION, EPOCH, 1).await.unwrap();
    let req: SendMessageRequest = serde_json::from_value(
        json!({"messageId": M_NOT_READ, "text": "also add a README line", "mode": "next"}),
    )
    .unwrap();
    l.admit(&run, PRINCIPAL, &req).await.unwrap();
    let attempt = match l
        .claim(&run, GENERATION, EPOCH, Some(M_NOT_READ), 1, false)
        .await
        .unwrap()
    {
        ClaimResponse::Claimed { messages, .. } => messages[0].attempt,
        other => panic!("{other:?}"),
    };
    l.outcome(
        &run,
        GENERATION,
        EPOCH,
        M_NOT_READ,
        attempt,
        &MessageOutcome::Submitted { turn: 2 },
    )
    .await
    .unwrap();
    let marked: MessageOutcome =
        serde_json::from_value(json!({"kind": "not-read", "detail": NOT_READ})).unwrap();
    l.outcome(&run, GENERATION, EPOCH, M_NOT_READ, attempt, &marked)
        .await
        .unwrap();
    run
}

fn never_sent_json() -> Value {
    json!({"messageId": M_NOT_READ, "mode": "next", "state": "delivered", "shown": "never-sent", "deliveredTurn": 2,
           "why": NOT_READ, "status": format!("never sent: {NOT_READ}")})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1325bfix_ham_runs_json_shows_a_message_the_run_marked_not_read_as_never_sent() {
    let fake = Fake::start().await;
    let run = run_with_a_message_not_read(&fake).await;
    let h = home(&fake, "d1325bfix-runs");
    let o = ham(&h, &["runs", "--json", "--no-runway"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    let row = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run)
        .cloned()
        .unwrap_or_else(|| panic!("no row of {run}: {v}"));
    assert_eq!(row["messages"], json!([never_sent_json()]), "{v}");
}

/// The same message reads the same in `ham watch`, from the record alone (the run's end notice is not among the run's events here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1325bfix_ham_watch_shows_the_same_message_as_never_sent_from_its_record() {
    let fake = Fake::start().await;
    let run = run_with_a_message_not_read(&fake).await;
    let h = home(&fake, "d1325bfix-watch");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().filter(|l| l.starts_with("message ")).collect();
    assert_eq!(
        lines,
        [format!("message {M_NOT_READ} never sent: {NOT_READ}")],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &run, "--once", "--json"]).await;
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(v["run"]["messages"], json!([never_sent_json()]), "{v}");
}
