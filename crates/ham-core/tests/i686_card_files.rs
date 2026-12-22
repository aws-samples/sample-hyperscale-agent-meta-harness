//! Issue 686: the card of a run that the no-progress brake stopped said "no file changed" and nothing else about the files, so a run that had
//! changed 16 files before the stretch the brake is about read as an empty run. The brake event carries `filesChanged`, the files that
//! differed from the code the run started from when the harness's brake fired, before the run's last turn. The run card now has a `Files` row right after its
//! `Detail` row, and the goal card a line right after its explanation, when that count is 1 or more; 0 keeps the lines of a run that
//! delivered no code, and an event without the count adds nothing. The explanation of the round rule names the stretch, not the whole run.
//! The Outcome and Detail rows stay as they were.
#![allow(clippy::unwrap_used)]

use ham_core::goal_card::from_events;
use ham_core::render::{FinalCard, final_card, final_card_shown};
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01MB2Q7K4D9XJ6C3E8F5R1TVWN";

/// The words of a window stop as agentd writes them since issue 1249.
const DETAIL: &str = "The harness ended the run: Cline made no progress in 20 minutes: no file changed and 12 of 12 tool calls counted as no progress. CPU idle.";
const LABEL: &str = "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes: no file changed and 12 of 12 tool calls counted as no progress)";

/// The label of the row, ten columns like the other rows of the card.
const FILES: &str = "Files     ";
const SIXTEEN: &str = "When the harness's brake fired, 16 files differed from the code the run started from (lifecycle records included).";
const ONE: &str = "When the harness's brake fired, 1 file differed from the code the run started from (lifecycle records included).";

const ROUND_EXPLAIN: &str = "Cline kept calling tools inside one round with no change outside the lifecycle records for the stretch named above, so the harness ended the run.";

/// The words of the stop after the helper calls stayed open past the harness's cancels, as `Watch::helper_gave_up` of agentd writes them.
const GAVE_UP_DETAIL: &str = "The harness ended the run: Cline made no progress: helper agent calls stayed open after the harness cancelled them 2 times. Helper agents were open about 20 minutes; 3 calls not counted.";
const GAVE_UP_EXPLAIN: &str = "Cline's helper agent calls stayed open after the harness cancelled them, so the harness ended the run.";

/// The sentences of every other rule as the base wrote them.
const OTHER_RULES: [(&str, &str); 7] = [
    (
        "blocked-twice",
        "Cline ended two rounds in a row with the same line that begins BLOCKED:, so the harness stopped the loop.",
    ),
    (
        "text-only-stall",
        "Several rounds in a row had no tool call and changed no file, so the harness stopped the loop.",
    ),
    (
        "no-progress",
        "Several rounds in a row changed no file, so the harness stopped the loop.",
    ),
    (
        "dead-loop",
        "The goal loop stopped and the harness's continues did not start it again.",
    ),
    (
        "unfinished-claim",
        "Cline called its goal-complete tool, but the round after it failed or ended with no message; the first line says which.",
    ),
    (
        "goal-cleared",
        "The goal left the loop's state and Cline never completed it.",
    ),
    (
        "a-rule-of-later",
        "The harness stopped the goal loop by a rule this client has no words for.",
    ),
];

fn event(n: u32, ty: &str, authority: &str, value: Value) -> Envelope {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MB2Q7K4D9XJ6C3E8F5{n:06}"), "runId": RUN, "seq": n, "ts": "2026-12-17T05:15:00Z",
        "type": ty, "authority": authority, "payload": {"kind": "inline", "value": value}
    });
    if authority == "agent" {
        v["agentId"] = json!("direct");
    }
    serde_json::from_value(v).unwrap()
}

/// A run on the Cline engine that a brake of `rule` ended, with `files` as the brake's `filesChanged`, then the harness's own end of it.
fn events(rule: &str, files: Option<u64>) -> Vec<Envelope> {
    events_with(rule, files, DETAIL)
}

/// [`events`] with the brake's words `text`.
fn events_with(rule: &str, files: Option<u64>, text: &str) -> Vec<Envelope> {
    let mut brake =
        json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": rule, "text": text});
    if let Some(n) = files {
        brake["filesChanged"] = json!(n);
    }
    vec![
        event(
            1,
            "session.started",
            "harness",
            json!({"agentId": "direct", "engine": "cline", "modelId": "m"}),
        ),
        event(
            2,
            "turn.progress",
            "agent",
            json!({"turn": 1, "kind": "goal-loop", "phase": "round", "rounds": 2, "status": "completed"}),
        ),
        event(3, "turn.progress", "agent", brake),
        event(
            4,
            "goal.status",
            "harness",
            json!({"status": "stalled", "phase": "delivering"}),
        ),
        event(
            5,
            "run.completed",
            "harness",
            json!({"status": "stalled", "outcome": "stopped_other", "label": LABEL, "detail": DETAIL}),
        ),
    ]
}

fn view(rule: &str, files: Option<u64>) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events(rule, files) {
        s.apply(e);
    }
    s.view()
}

fn split(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn card_lines(v: &RunView) -> Vec<String> {
    split(&final_card(v, &FinalCard::default()))
}

fn goal_lines(v: &RunView) -> Vec<String> {
    v.goal_brake.as_ref().expect("a brake card").lines(RUN, 400)
}

/// The row right after the `Detail` row of `lines`.
fn after_detail(lines: &[String]) -> Option<String> {
    let at = lines.iter().position(|l| l.starts_with("Detail    "))?;
    lines.get(at + 1).cloned()
}

/// The line right after the explanation of the goal card.
fn after_explain(v: &RunView) -> Option<String> {
    let c = v.goal_brake.as_ref().unwrap();
    let lines = goal_lines(v);
    let at = lines.iter().position(|l| *l == c.explain())?;
    lines.get(at + 1).cloned()
}

/// The Outcome and Detail rows are those the base renders: the label and the detail as delivered, the one right under the other.
fn outcome_and_detail_unchanged(lines: &[String]) {
    let o = lines
        .iter()
        .position(|l| *l == format!("Outcome   {LABEL}"));
    let d = lines
        .iter()
        .position(|l| *l == format!("Detail    {DETAIL}"));
    assert!(o.is_some(), "{lines:#?}");
    assert_eq!(d, o.map(|o| o + 1), "{lines:#?}");
}

#[test]
fn i686_sixteen_changed_files_give_the_files_row_right_after_the_detail_row() {
    let v = view("round-no-progress", Some(16));
    let want = format!("{FILES}{SIXTEEN}");
    let lines = card_lines(&v);
    assert_eq!(after_detail(&lines), Some(want.clone()), "{lines:#?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("Files ")).count(), 1);
    let shown = split(&final_card_shown(&v, &FinalCard::default()));
    assert_eq!(after_detail(&shown), Some(want), "{shown:#?}");
}

#[test]
fn i686_sixteen_changed_files_give_the_goal_card_line_right_after_the_explanation() {
    let v = view("round-no-progress", Some(16));
    let lines = goal_lines(&v);
    assert_eq!(after_explain(&v).as_deref(), Some(SIXTEEN), "{lines:#?}");
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("differed from the code"))
            .count(),
        1
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "To go on from the code this run delivered:"),
        "{lines:#?}"
    );
}

#[test]
fn i686_both_cards_say_it_whatever_rule_stopped_the_run() {
    for (rule, _) in OTHER_RULES {
        let v = view(rule, Some(16));
        assert_eq!(after_explain(&v).as_deref(), Some(SIXTEEN), "{rule}");
        assert_eq!(
            after_detail(&card_lines(&v)),
            Some(format!("{FILES}{SIXTEEN}")),
            "{rule}"
        );
    }
}

#[test]
fn i686_one_changed_file_is_one_file_on_both_cards() {
    let v = view("round-no-progress", Some(1));
    let lines = card_lines(&v);
    assert_eq!(
        after_detail(&lines),
        Some(format!("{FILES}{ONE}")),
        "{lines:#?}"
    );
    assert_eq!(
        after_explain(&v).as_deref(),
        Some(ONE),
        "{:#?}",
        goal_lines(&v)
    );
}

#[test]
fn i686_no_changed_file_adds_neither_and_keeps_the_no_delivery_lines() {
    let v = view("round-no-progress", Some(0));
    let lines = card_lines(&v);
    assert!(!lines.iter().any(|l| l.starts_with("Files ")), "{lines:#?}");
    let goal = goal_lines(&v);
    assert!(
        !goal.iter().any(|l| l.contains("differed from the code")),
        "{goal:#?}"
    );
    assert!(
        goal.iter()
            .any(|l| l == "Cline changed no file, so this run delivered no code."),
        "{goal:#?}"
    );
    assert!(
        goal.iter()
            .any(|l| l == "To try again from the same start:"),
        "{goal:#?}"
    );
    // the counter line follows the explanation, as at the base
    assert_eq!(
        after_explain(&v).as_deref(),
        Some("The goal loop ran 2 rounds; the last one completed.")
    );
}

#[test]
fn i686_a_brake_without_a_count_adds_neither() {
    let v = view("round-no-progress", None);
    let lines = card_lines(&v);
    assert!(!lines.iter().any(|l| l.starts_with("Files ")), "{lines:#?}");
    let goal = goal_lines(&v);
    assert!(
        !goal.iter().any(|l| l.contains("differed from the code")),
        "{goal:#?}"
    );
    assert_eq!(
        after_explain(&v).as_deref(),
        Some("The goal loop ran 2 rounds; the last one completed.")
    );
    assert!(
        goal.iter()
            .any(|l| l == "To go on from the code this run delivered:"),
        "{goal:#?}"
    );
}

#[test]
fn i686_the_outcome_and_detail_rows_stay_as_they_were() {
    for files in [Some(16), Some(1), Some(0), None] {
        outcome_and_detail_unchanged(&card_lines(&view("round-no-progress", files)));
    }
}

#[test]
fn i686_the_round_rule_explanation_names_the_stretch_not_the_run() {
    let c = from_events(events("round-no-progress", Some(16)).iter()).unwrap();
    assert_eq!(c.explain(), ROUND_EXPLAIN);
    assert!(!c.explain().contains("no new text"), "{}", c.explain());
}

#[test]
fn i686_every_other_rule_keeps_its_explanation() {
    for (rule, sentence) in OTHER_RULES {
        let c = from_events(events(rule, None).iter()).unwrap();
        assert_eq!(c.explain(), sentence, "{rule}");
    }
}

#[test]
fn i686_the_helper_give_up_card_names_no_stretch() {
    let c = from_events(events_with("round-no-progress", Some(16), GAVE_UP_DETAIL).iter()).unwrap();
    assert_eq!(c.explain(), GAVE_UP_EXPLAIN);
    let lines = c.lines(RUN, 400);
    assert!(lines.iter().any(|l| l == GAVE_UP_EXPLAIN), "{lines:#?}");
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("for the stretch named above")),
        "{lines:#?}"
    );
    // every other card of the round rule keeps the stretch sentence
    let other = from_events(events("round-no-progress", Some(16)).iter()).unwrap();
    assert_eq!(other.explain(), ROUND_EXPLAIN);
}

/// The give-up card is told apart by the words of agentd's stop (`Watch::helper_gave_up` in `crates/agentd/src/direct/goal/watch.rs`,
/// read from the source; nothing is built from agentd): when agentd rewords that stop, this fails, so the card does not fall back to the
/// stretch sentence unseen.
#[test]
fn i686_the_give_up_words_of_the_card_are_the_words_agentd_writes() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agentd/src/direct/goal/watch.rs");
    let text = std::fs::read_to_string(&path).unwrap();
    let body = text
        .split("pub fn helper_gave_up(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("the function `Watch::helper_gave_up` is in watch.rs");
    let words = GAVE_UP_DETAIL
        .strip_prefix("The harness ended the run: Cline")
        .and_then(|rest| rest.split(" 2 times").next())
        .unwrap();
    assert!(
        body.contains(&format!("\"{{}}{words} {{times}} times\"")),
        "watch.rs writes other words than {words:?}:\n{body}"
    );
}
