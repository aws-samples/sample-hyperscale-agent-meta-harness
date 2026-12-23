//! Issue 1257: `ham say <runId> <text> --next` to a run the stage holds (started with `--after` or `--start-at`, not started yet) printed
//! `ham: run <id> did not take the message: HTTP 409: the run has no live Cline session to take a message (no-live-session)` and exited 1.
//! The stage now stores the message for the run's first prompt: `ham say` exits 0 and its line, and its `--json` line, say that the coding
//! agent gets the text with its first prompt because the run has not started. `--now` to such a run exits 1, sends nothing and names
//! `--next`.
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::Api;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use harness_protocol::messages::{MessageMode, MessageState};
use home::{ham, ham_stdin, home, new_run, text};
use serde_json::{Value, json};
use std::sync::Arc;
use support::Fake;

/// The words of a `next` message stored before the run's first session (`ham_core::messages::status_line_for`).
const FIRST_PROMPT: &str = "waiting for the run to start: one waiting message goes out with Cline's first prompt, the others after its turns";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(
            &fake.endpoint,
            Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ))
}

/// A run the stage holds until another run delivers: `active`, with the start condition on its Run item, and no Agent item.
async fn held(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    let mut g = fake.mem.inner.lock().unwrap();
    let item = g.runs.get_mut(&run).unwrap();
    let mut v = serde_json::to_value(&*item).unwrap();
    v["startWhen"] = json!({"afterRun": "01K6A0000000000000000012S8"});
    *item = serde_json::from_value(v).unwrap();
    drop(g);
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1257_say_next_on_a_held_run_from_stdin_queues_the_text_for_the_first_prompt() {
    let fake = Fake::start().await;
    let run = held(&fake, "i1257-next").await;
    let h = home(&fake, "i1257-next");
    let o = ham_stdin(
        &h,
        &["say", &run, "-", "--next"],
        &[],
        b"Delete the stale fixture before the goal check.\n",
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let page = api(&fake).list_messages(&run).await.unwrap();
    assert_eq!(page.messages.len(), 1, "one message is stored");
    let m = &page.messages[0];
    assert_eq!(
        (m.mode, m.state, m.epoch.as_deref()),
        (MessageMode::Next, MessageState::Pending, None)
    );
    assert_eq!(
        text(&o.stdout).trim(),
        format!(
            "message {} for run {run} is pending: {FIRST_PROMPT}",
            m.message_id
        )
    );
    // `ham say --status` says the same words.
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout).trim(),
        format!(
            "message {} for run {run} is pending: {FIRST_PROMPT}",
            m.message_id
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1257_say_next_json_on_a_held_run_says_the_agent_gets_it_with_its_first_prompt() {
    let fake = Fake::start().await;
    let run = held(&fake, "i1257-json").await;
    let h = home(&fake, "i1257-json");
    let o = ham(
        &h,
        &["say", &run, "Keep the red record.", "--next", "--json"],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let page = api(&fake).list_messages(&run).await.unwrap();
    let m = &page.messages[0];
    let line: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        line,
        json!({"runId": run, "messageId": m.message_id, "mode": "next", "state": "pending", "outcome": "accepted",
               "status": FIRST_PROMPT})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1257_say_now_on_a_held_run_exits_1_sends_nothing_and_names_next() {
    let fake = Fake::start().await;
    let run = held(&fake, "i1257-now").await;
    let h = home(&fake, "i1257-now");
    let o = ham(&h, &["say", &run, "Stop.", "--now"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert_eq!(
        err.trim(),
        format!(
            "ham: run {run} has not started yet: there is no turn to interrupt; --next queues the text for the run's first prompt"
        )
    );
    assert_eq!(fake.mem.posts(&format!("/v1/runs/{run}/messages")).len(), 0);
    assert!(
        api(&fake)
            .list_messages(&run)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
}
