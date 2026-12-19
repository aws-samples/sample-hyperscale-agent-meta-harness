//! Issue 1423: `ham watch` in line mode prints the card of a goal-loop brake once. For a run that a rule stopped for no progress it names
//! `ham resume <runId>` whole on a line of its own, then the exception of a run started with files `ham` uploaded (`ham continue` with the
//! same `--attach`); for a run whose status is `complete` it names no resume. The headline holds the stop's first sentence, with no cut
//! run id (the issue's watch card read "Next: ham pull 01MA0DC2JKJ6FHA7WDSYPGDNB…").
#![allow(clippy::unwrap_used)]

use ham::watch::InputMemo;
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01MA0DC2JKJ6FHA7WDSYPGDNBT";
const TEXT: &str = "The harness ended the run: Cline made no progress in 33 tool calls in a row: no file changed and no new text appeared. Next: ham pull 01MA0DC2JKJ6FHA7WDSYPGDNBT or ham continue 01MA0DC2JKJ6FHA7WDSYPGDNBT '<prompt>'. CPU idle.";

fn event(n: u32, ty: &str, authority: &str, value: Value) -> Envelope {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MB3R8M5E0YK7D4F9G6{n:06}"), "runId": RUN, "seq": n, "ts": "2026-12-17T05:20:00Z",
        "type": ty, "authority": authority, "payload": {"kind": "inline", "value": value}
    });
    if authority == "agent" {
        v["agentId"] = json!("direct");
    }
    serde_json::from_value(v).unwrap()
}

fn view(status: &str) -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(event(
        1,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": "round-no-progress", "text": TEXT, "filesChanged": 1}),
    ));
    s.apply(event(
        2,
        "goal.status",
        "harness",
        json!({"status": status, "phase": "delivering"}),
    ));
    s.view()
}

#[test]
fn i1423_the_watch_card_of_a_stalled_run_names_ham_resume_with_the_whole_run_id() {
    let mut memo = InputMemo::new();
    let printed = memo.lines(&view("stalled"));
    let text = printed.join("\n");
    assert!(
        printed
            .iter()
            .any(|l| l.trim() == format!("ham resume {RUN}")),
        "{text}"
    );
    assert!(text.contains("--attach"), "{text}");
    assert!(
        printed
            .iter()
            .any(|l| l.trim() == format!("ham continue {RUN} '<what Cline should do next>'")),
        "{text}"
    );
    assert!(!text.contains('\u{2026}'), "{text}");
    assert!(!text.contains("ham pull"), "{text}");
    assert!(
        memo.lines(&view("stalled")).is_empty(),
        "the card prints once"
    );
}

#[test]
fn i1423_the_watch_card_of_a_complete_run_names_no_resume() {
    let mut memo = InputMemo::new();
    let text = memo.lines(&view("complete")).join("\n");
    assert!(text.contains("Goal loop stopped by the harness:"), "{text}");
    assert!(!text.contains("ham resume"), "{text}");
    assert!(
        text.contains(&format!("ham continue {RUN} '<what Cline should do next>'")),
        "{text}"
    );
}
