//! `ham watch` in line mode and the card of a goal-loop brake: the card prints once when the brake is read, in plain lines, and
//! names the follow-up command. It never says that a run needs to be cancelled (the harness already ended it) and never calls the work
//! verified, tested, gated or evaluated.
#![allow(clippy::unwrap_used)]

use ham::watch::InputMemo;
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";

fn goal(n: u32, phase: &str, extra: Value) -> Envelope {
    let mut v = json!({"turn": 1, "kind": "goal-loop", "phase": phase});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": "2026-10-16T08:15:00Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": v}
    }))
    .unwrap()
}

fn view(events: Vec<Envelope>) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

fn braked() -> RunView {
    view(vec![
        goal(1, "round", json!({"rounds": 4, "status": "completed"})),
        goal(
            2,
            "brake",
            json!({"rule": "blocked-twice", "text": "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Its words: \"BLOCKED: need the API key\""}),
        ),
    ])
}

#[test]
fn the_card_prints_once_with_the_rule_the_rounds_and_the_follow_up_command() {
    let mut memo = InputMemo::new();
    let v = braked();
    let first = memo.lines(&v).join("\n");
    assert!(first.contains("The harness ended the run:"), "{first}");
    assert!(first.contains("4 rounds"), "{first}");
    assert!(first.contains("BLOCKED: need the API key"), "{first}");
    assert!(first.contains(&format!("ham continue {RUN}")), "{first}");
    assert!(!first.contains("ham cancel"), "{first}");
    for w in ["verified", "tested", "gated", "evaluated"] {
        assert!(!first.to_lowercase().contains(w), "{first}");
    }
    assert!(memo.lines(&v).is_empty(), "the card prints once");
    println!("WATCH-GOAL-BRAKE TRIGGER PRESENT: card printed once, follow-up command named");
}

#[test]
fn a_run_without_a_brake_prints_nothing() {
    let mut memo = InputMemo::new();
    let v = view(vec![goal(
        1,
        "round",
        json!({"rounds": 2, "status": "completed"}),
    )]);
    assert!(memo.lines(&v).is_empty());
}

/// Issue 1439: `ham watch` in line mode says why the loop went on, in the worker's sentence, once for each note.
#[test]
fn i1439_the_watch_says_once_why_the_loop_went_on() {
    let said = |from: u64, to: u64| {
        format!(
            "Goal loop goes on: rounds {from} to {to} changed no file but had new tool answers. The goal now quotes the card's checks."
        )
    };
    let note = |n: u32, from: u64, to: u64| {
        goal(
            n,
            "go-on",
            json!({"from": from, "to": to, "text": said(from, to)}),
        )
    };
    let mut memo = InputMemo::new();
    let first = view(vec![note(1, 2, 6)]);
    assert_eq!(
        memo.lines(&first),
        [said(2, 6)],
        "the watch does not say why the loop went on"
    );
    assert!(memo.lines(&first).is_empty(), "the line prints once");
    let second = view(vec![note(1, 2, 6), note(2, 7, 11)]);
    assert_eq!(memo.lines(&second), [said(7, 11)]);
    // The view keeps the newest 32 notes, and a note comes before the card of the stop that followed it.
    let mut all: Vec<Envelope> = (1..=40)
        .map(|n| note(n, 5 * u64::from(n), 5 * u64::from(n) + 4))
        .collect();
    all.push(goal(
        41,
        "brake",
        json!({"rule": "no-progress", "text": "The harness ended the run: 5 rounds in a row changed no file and brought nothing new."}),
    ));
    let lines = InputMemo::new().lines(&view(all));
    assert_eq!(lines[0], said(45, 49), "{lines:#?}");
    assert_eq!(lines[31], said(200, 204), "{lines:#?}");
    assert_eq!(lines[32], "Goal loop stopped by the harness:", "{lines:#?}");
}
