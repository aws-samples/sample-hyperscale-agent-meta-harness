//! Issue 1324: the card of a goal loop the harness ended under the rule `unfinished-claim`. The round that followed the goal-complete call
//! ended `failed` (or `aborted`), or ended `completed` with no message; the stop text names which, and the round's own error when its
//! record carried one. The card's sentence for the rule covers both ends and points at that first line, which the card shows whole.
#![allow(clippy::unwrap_used)]

use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const FAILED_STOP: &str = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error \"Bedrock answered 503: the model is overloaded\". Rule: unfinished-claim.";

fn event(n: u32, value: Value) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": "2026-10-16T08:15:00Z", "type": "turn.progress", "authority": "agent", "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

fn view_of(text: &str, status: &str) -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(event(
        1,
        json!({"turn": 1, "kind": "goal-loop", "phase": "round", "rounds": 9, "status": status}),
    ));
    s.apply(event(
        2,
        json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": "unfinished-claim", "text": text}),
    ));
    s.view()
}

#[test]
fn i1324_the_card_of_an_unfinished_claim_names_how_the_round_ended() {
    let v = view_of(FAILED_STOP, "failed");
    let card = v.goal_brake.expect("a card");
    assert_eq!(card.rule, "unfinished-claim");
    assert_eq!(
        card.explain(),
        "Cline called its goal-complete tool, but the round after it failed or ended with no message; the first line says which.",
        "TRIGGER PRESENT: the card says the round did not end with a message for a round that failed"
    );
    let lines = card.lines(RUN, 400).join("\n");
    assert!(
        lines.contains("but its round ended failed with the error \"Bedrock answered 503: the model is overloaded\""),
        "{lines}"
    );
    assert!(lines.contains("the last one failed"), "{lines}");
}

// The card's headline keeps 160 characters of the stop, so it cuts a long error of the round; the cut closes the quote, with the ellipsis
// inside it.
#[test]
fn i1324_the_card_headline_closes_the_quote_where_it_cuts_the_error() {
    let stop = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error \"Bedrock answered 503: the model is overloaded right now, try again later\". Rule: unfinished-claim.";
    let card = view_of(stop, "failed").goal_brake.expect("a card");
    assert!(card.headline.ends_with("…\""), "{}", card.headline);
    assert_eq!(
        card.headline.matches('"').count() % 2,
        0,
        "{}",
        card.headline
    );
    assert!(card.headline.chars().count() <= 160, "{}", card.headline);
}
