//! Issue 1325: `ham say <runId> --status` reads a message the run's end marked not read as the other readers of a message do. agentd's
//! close marks the record of a delivered message the engine never reached with the outcome `not-read` (it stays delivered in its turn and
//! its `detail` holds the run's sentence, `ham_core::messages::record_note`). `ham runs --json` and `ham watch` show it never sent; the
//! status of `ham say` keeps its line form (`message <id> for run <runId> is <state>: <words>`, the stored state) and its words say never
//! sent with the run's sentence, in the text and in the `status` member of the JSON line, never "delivered in turn N".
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
const M_NOT_READ: &str = "01M9P0G1B2C3D4E5F6G7H8J9KN";
const M_READ: &str = "01M9P0G1B2C3D4E5F6G7H8J9KP";
const NOT_READ: &str = "not read; the run ended before this message was reached";

/// A working run with two messages that went out in turns 2 and 3; the run's end marked the first not read.
async fn run_with_a_message_not_read(fake: &Fake) -> String {
    let run = new_run(fake, "i1325-say-status").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let l = Ledger::new(fake.mem.msgs.clone());
    l.report_session(&run, GENERATION, EPOCH, 1).await.unwrap();
    for (id, turn, marked) in [(M_NOT_READ, 2, true), (M_READ, 3, false)] {
        let req: SendMessageRequest = serde_json::from_value(
            json!({"messageId": id, "text": "also add a README line", "mode": "next"}),
        )
        .unwrap();
        l.admit(&run, PRINCIPAL, &req).await.unwrap();
        let attempt = match l
            .claim(&run, GENERATION, EPOCH, Some(id), 1, false)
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
            id,
            attempt,
            &MessageOutcome::Submitted { turn },
        )
        .await
        .unwrap();
        if marked {
            let not_read: MessageOutcome =
                serde_json::from_value(json!({"kind": "not-read", "detail": NOT_READ})).unwrap();
            l.outcome(&run, GENERATION, EPOCH, id, attempt, &not_read)
                .await
                .unwrap();
        }
    }
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325_ham_say_status_shows_a_message_the_run_marked_not_read_as_never_sent() {
    let fake = Fake::start().await;
    let run = run_with_a_message_not_read(&fake).await;
    let h = home(&fake, "i1325-say-status");
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            format!("message {M_NOT_READ} for run {run} is delivered: never sent: {NOT_READ}"),
            format!("message {M_READ} for run {run} is delivered: delivered in turn 3"),
        ],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1325_ham_say_status_json_says_never_sent_for_a_message_the_run_marked_not_read() {
    let fake = Fake::start().await;
    let run = run_with_a_message_not_read(&fake).await;
    let h = home(&fake, "i1325-say-status-json");
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let lines: Vec<Value> = text(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            json!({"runId": run, "messageId": M_NOT_READ, "mode": "next", "state": "delivered",
                   "status": format!("never sent: {NOT_READ}")}),
            json!({"runId": run, "messageId": M_READ, "mode": "next", "state": "delivered",
                   "status": "delivered in turn 3"}),
        ]
    );
}
