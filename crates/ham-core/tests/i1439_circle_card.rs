//! Issue 1439: what the user reads when rounds without a changed file went on or ended a run. The card of a `no-progress` stop that names what
//! was compared says that the rounds brought nothing new and shows the rounds and what was equal; the stop of an earlier worker, which compared
//! the files alone, keeps the card it had. The line of a `go-on` note is the worker's sentence.
#![allow(clippy::unwrap_used)]

use ham_core::goal_card::{GoalBrakeCard, from_events};
use ham_core::notice::{NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const FIRST: &str =
    "The harness ended the run: 5 rounds in a row changed no file and brought nothing new.";
const COMPARED: &str = "Rounds 2 to 6 were compared: the files were the same, and the harness saw no new tool answer, no new check result and no new line in the records.";
const EARLIER: &str =
    "The harness ended the run: 5 rounds in a row changed no file. Rule: no-progress.";

fn goal(phase: &str, extra: Value) -> Envelope {
    let mut v = json!({"turn": 1, "kind": "goal-loop", "phase": phase});
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000001", "runId": RUN, "agentId": "direct", "seq": 1,
        "ts": "2026-12-23T08:15:00Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": v}
    }))
    .unwrap()
}

fn card(text: &str) -> GoalBrakeCard {
    let e = goal("brake", json!({"rule": "no-progress", "text": text}));
    from_events([&e]).unwrap()
}

#[test]
fn i1439_the_card_of_a_circle_says_that_nothing_was_new_and_what_was_compared() {
    let c = card(&format!("{FIRST} Rule: no-progress. {COMPARED}"));
    let lines = c.lines(RUN, 400);
    assert_eq!(
        c.explain(),
        "Several rounds in a row changed no file and brought nothing new, so the harness stopped the loop."
    );
    assert_eq!(lines[0], format!("{FIRST} Rule: no-progress."));
    assert_eq!(lines[1], c.explain());
    assert_eq!(lines[2], COMPARED, "{lines:#?}");
}

/// A stop past the bound of what counts as new: the card does not say that nothing was new, and it shows what still changed.
#[test]
fn i1439_the_card_of_a_stop_past_the_bound_says_what_still_changed() {
    let first = "The harness ended the run: 5 rounds in a row changed no file and brought nothing that still counts as new.";
    let compared = "Rounds 1 to 2 of this session and the 3 before it were compared: the files were the same; only short answers changed; that counts in at most 5 rounds between two changed files.";
    let c = card(&format!("{first} Rule: no-progress. {compared}"));
    assert_eq!(
        c.explain(),
        "Several rounds in a row changed no file and brought nothing that still counts as new, so the harness stopped the loop."
    );
    let lines = c.lines(RUN, 400);
    assert_eq!(lines[0], format!("{first} Rule: no-progress."));
    assert_eq!(lines[2], compared, "{lines:#?}");
}

/// Guard, green on the base too: a stop of an earlier worker compared the files alone, and its card does not say more.
#[test]
fn i1439_the_card_of_an_earlier_workers_stop_is_as_it_was() {
    let c = card(EARLIER);
    assert_eq!(
        c.explain(),
        "Several rounds in a row changed no file, so the harness stopped the loop."
    );
    assert!(
        !c.lines(RUN, 400).iter().any(|l| l.contains("compared")),
        "{:#?}",
        c.lines(RUN, 400)
    );
}

/// Guard, green on the base too: a client of any release shows the worker's sentence of a phase it has no words for.
#[test]
fn i1439_the_line_of_a_go_on_note_is_the_workers_sentence() {
    let text = "Goal loop goes on: rounds 2 to 6 changed no file but had new tool answers. The goal now quotes the card's checks.";
    let n = notice_of(&goal("go-on", json!({"text": text}))).unwrap();
    assert_eq!(n.kind, NoticeKind::GoalLoop);
    assert_eq!(n.text, text);
}
