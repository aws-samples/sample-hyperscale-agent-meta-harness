//! Issue 1360: the line the TUI shows when the run's message list says admission is closed. Admission closes at the run's last seal,
//! before its end sequence has delivered the work, so the line says the work is delivered when the run ends, never that it is now.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::tui::ext::Done;
use ham::tui::{App, Msg};
use ham_core::messages::MessagesPage;
use serde_json::{Value, json};

fn record() -> Value {
    let path = format!(
        "{}/../ham-core/tests/fixtures/capability/first-engine.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// A working run on an image that offers message control, whose message list says admission is closed.
fn closed() -> App {
    let mut events = base_events();
    events.push(capability_event(4, record()));
    let mut app = ready(events);
    let page: MessagesPage =
        serde_json::from_value(json!({"runId": RUN, "messages": [], "admission": "closed",
        "epoch": "s-1", "epochNo": 1, "watermark": 9}))
        .unwrap();
    app.update(Msg::Ext(Done::Messages {
        run_id: RUN.into(),
        result: Ok(page),
    }));
    app
}

#[test]
fn i1360_the_closed_admission_line_says_the_work_is_delivered_when_the_run_ends_not_now() {
    let mut app = closed();
    let mut clock = Clock::new();
    let effects = send(&mut app, &mut clock, "keep the old file name");
    assert!(effects.is_empty(), "nothing is sent: {effects:?}");
    assert_eq!(app.chat_text().as_deref(), Some("keep the old file name"));
    // The screen wraps the line: read it as one text.
    let text = screen(&app, 220, 40)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("the run is ending"), "{text}");
    assert!(
        !text.contains("its work is delivered,"),
        "the line says the work is delivered while the run is still ending: {text}"
    );
    assert!(
        text.contains("delivered when the run ends"),
        "the line does not say when the work is delivered: {text}"
    );
}
