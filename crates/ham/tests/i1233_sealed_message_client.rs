//! Issue 1233: a message the run's end rejected before it went out shows in `ham watch` and in `ham say <runId> --status`: its id, the state
//! `rejected` and the reason `run-sealed`. `ham watch` reads the worker's notice (`turn.progress`, kind `notify`, reason
//! `message-not-delivered`) and prints it in line mode once and in the JSON view as `messageNotices`; `ham say <runId> --status` reads the
//! control plane's own view of each message of the run (`GET /v1/runs/{runId}/messages`), also after the run has ended.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::watch::{LineMemo, view_json};
use ham_core::state::RunState;
use harness_protocol::envelope::Envelope;
use harness_protocol::messages::SendMessageRequest;
use home::{ham, home, new_run, text};
use serde_json::{Value, json};
use support::Fake;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const MID: &str = "01M9AWGV9P6RPC7Y1PF66S6JJQ";
const DETAIL: &str =
    "not delivered: the run ended before this message went out (rejected, run-sealed)";

fn not_delivered(n: u32) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-12-08T19:50:{:02}Z", n), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": {"turn": 1, "kind": "notify", "reason": "message-not-delivered", "detail": DETAIL,
            "messageId": MID, "state": "rejected", "messageReason": "run-sealed"}}
    }))
    .unwrap()
}

#[test]
fn i1233_ham_watch_prints_the_message_the_run_end_rejected_once_in_lines_and_in_json() {
    let mut s = RunState::new(RUN);
    s.apply(not_delivered(16));
    let mut memo = LineMemo::new();
    assert_eq!(
        memo.lines(&s.view(), 0),
        vec![format!("message {MID} {DETAIL}")]
    );
    assert!(memo.lines(&s.view(), 1).is_empty(), "printed once");
    assert_eq!(
        view_json(&s.view())["messageNotices"],
        json!([{"at": "2026-12-08T19:50:16Z", "reason": "message-not-delivered", "messageId": MID, "text": DETAIL,
                "state": "rejected", "messageReason": "run-sealed"}])
    );
}

async fn admit(fake: &Fake, run: &str, id: &str, text: &str) {
    let req: SendMessageRequest =
        serde_json::from_value(json!({"messageId": id, "text": text, "mode": "next"})).unwrap();
    message_ledger::Ledger::new(fake.mem.msgs.clone())
        .admit(run, "arn:aws:iam::000000000000:user/test", &req)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1233_ham_say_status_shows_each_message_with_its_stored_state_and_reason_after_the_run_ended()
 {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1233-status").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    admit(&fake, &run, MID, "Coordinator note: RV-INT2-03").await;
    // The run ends while the message waits: the control plane closes it (run-sealed).
    message_ledger::Ledger::new(fake.mem.msgs.clone())
        .close(&run, message_ledger::CloseReason::Finalize)
        .await
        .unwrap();
    fake.mem.harness(
        &run,
        harness_protocol::envelope::EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    let h = home(&fake, "i1233-status");
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout).trim(),
        format!(
            "message {MID} for run {run} is rejected (run-sealed): not sent: the run was ending"
        )
    );
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let line: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        line,
        json!({"runId": run, "messageId": MID, "mode": "next", "state": "rejected", "reason": "run-sealed",
               "status": "not sent: the run was ending"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ham_say_status_of_a_run_with_no_message_says_so() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1233-status-none").await;
    let h = home(&fake, "i1233-status-none");
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout).trim(), format!("run {run} has no message"));
}
