//! Issue 1233: while a `--next` message waits and the run's turn retries after a provider failure, the TUI's pending row and the `ham say`
//! line name the retry chain; with no retry under way both keep their words byte for byte ("waits for this turn to end", "waiting for Cline to
//! finish its turn").
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use chatfx::*;
use ham::tui::ext::Done;
use ham::tui::{App, Msg};
use ham_core::messages::MessagesPage;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use home::{ham, home, new_run, text};
use serde_json::{Value, json};
use support::Fake;

const WAITS_RETRY: &str = "waits for this turn to end; the turn retries after a provider failure (try 2 of 4), and the message goes out with the next try";

fn progress(seq: u64, v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01K6A00000000000000000{seq:04}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq,
        ts: T0.into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value: v },
    }
}

fn retry(seq: u64) -> Envelope {
    progress(
        seq,
        json!({"turn": 1, "kind": "provider-retry", "attempt": 2, "of": 4, "class": "transient", "backoffS": 12,
               "detail": "Internal error: The operation timed out."}),
    )
}

fn record() -> Value {
    let path = format!(
        "{}/../ham-core/tests/fixtures/capability/first-engine.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn pending_page(text: &str) -> Msg {
    let page: MessagesPage = serde_json::from_value(json!({"runId": RUN, "admission": "open", "epoch": "s-1", "epochNo": 1, "watermark": 1,
        "messages": [{"messageId": "01M5A2R7K3C9XJ4D8E6FM00001", "seq": 1, "mode": "next", "state": "pending", "text": text,
                      "epoch": "s-1", "epochNo": 1, "acceptedAt": T0, "updatedAt": T0}]}))
    .unwrap();
    Msg::Ext(Done::Messages {
        run_id: RUN.into(),
        result: Ok(page),
    })
}

fn row(app: &App, needle: &str) -> String {
    screen(app, 220, 40)
        .lines()
        .find(|l| l.starts_with("you") && l.contains(needle) && l.contains('\u{2014}'))
        .unwrap_or_else(|| panic!("no pending row has {needle:?}:\n{}", screen(app, 220, 40)))
        .to_string()
}

#[test]
fn i1233_the_pending_row_names_the_retry_chain_while_the_run_view_shows_a_retry() {
    let mut events = base_events();
    events.push(capability_event(4, record()));
    events.push(retry(5));
    let mut app = ready(events);
    app.update(pending_page("Coordinator note"));
    // TRIGGER PRESENT: the run view shows a retry.
    assert!(screen(&app, 220, 40).contains("provider error, try 2 of 4"));
    assert!(
        row(&app, "Coordinator note").ends_with(WAITS_RETRY),
        "{}",
        row(&app, "Coordinator note")
    );
}

#[test]
fn the_pending_row_keeps_its_words_with_no_retry_and_after_the_engine_works_again() {
    let mut events = base_events();
    events.push(capability_event(4, record()));
    let mut app = ready(events);
    app.update(pending_page("Coordinator note"));
    assert!(row(&app, "Coordinator note").ends_with("\u{2014} waits for this turn to end"));
    // After a retry, the engine's next words end the retry in the run view, and the row's words with it.
    let mut events = base_events();
    events.push(capability_event(4, record()));
    events.push(retry(5));
    events.push(progress(
        6,
        json!({"turn": 1, "kind": "message", "text": "Working again."}),
    ));
    let mut app = ready(events);
    app.update(pending_page("Coordinator note"));
    assert!(row(&app, "Coordinator note").ends_with("\u{2014} waits for this turn to end"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1233_ham_say_next_names_the_retry_chain_while_the_run_retries() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1233-say-retry").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    fake.mem.agent(
        &run,
        "direct",
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "provider-retry", "attempt": 2, "of": 4, "class": "transient", "backoffS": 12,
               "detail": "Internal error: The operation timed out."}),
    );
    let h = home(&fake, "i1233-say-retry");
    let o = ham(&h, &["say", &run, "Coordinator note", "--next"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let line = text(&o.stdout);
    assert!(
        line.trim().ends_with(&format!(
            "for run {run} is pending: waiting for Cline to finish its turn; the turn retries after a provider failure (try 2 of 4), and the message goes out with the next try"
        )),
        "{line}"
    );
}
