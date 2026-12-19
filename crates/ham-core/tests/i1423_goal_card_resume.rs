//! Issue 1423: the card of a goal-loop brake names the command that continues the run. A run that a rule stopped for no progress ends
//! `stalled`, and `ham resume <runId>` sends the request it was started with (its compute, model and settings); `ham continue` starts a
//! new request with a new prompt. So the card of such a stop names `ham resume <runId>`, and in one more line the exception: a run started
//! with files that `ham` uploaded is continued with `ham continue <runId>` and the same `--attach`, which uploads the files again. A rule
//! whose run stays `complete` (`blocked-twice`, `unfinished-claim`, `goal-cleared`), or a run whose status is `complete`, gets no resume
//! advice. The card's headline drops the worker's trailing `Next: ...` sentence, which the card's own lines replace, and is never cut
//! inside a run id.
#![allow(clippy::unwrap_used)]

use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01MB2Q7K4D9XJ6C3E8F5R1TVWN";
/// The run of the issue's evidence.
const ISSUE_RUN: &str = "01MA0DC2JKJ6FHA7WDSYPGDNBT";
/// The brake text of the issue's evidence, as the worker of v5.73 wrote it.
const ISSUE_TEXT: &str = "The harness ended the run: Cline made no progress in 33 tool calls in a row: no file changed and no new text appeared. Next: ham pull 01MA0DC2JKJ6FHA7WDSYPGDNBT or ham continue 01MA0DC2JKJ6FHA7WDSYPGDNBT '<prompt>'. CPU idle.";
const ISSUE_FIRST: &str = "The harness ended the run: Cline made no progress in 33 tool calls in a row: no file changed and no new text appeared.";

const NO_PROGRESS: [(&str, &str); 4] = [
    (
        "round-no-progress",
        "The harness ended the run: Cline made no progress in 30 tool calls in a row: no file changed and no new text appeared.",
    ),
    (
        "no-progress",
        "The harness ended the run: 5 rounds in a row changed no file.",
    ),
    (
        "text-only-stall",
        "The harness ended the run: 3 rounds in a row had no tool call and changed no file.",
    ),
    (
        "dead-loop",
        "The harness ended the run: the goal loop stopped 2 times in a row with no change to the files in between (the last round ended failed).",
    ),
];

const COMPLETE_RULES: [(&str, &str); 3] = [
    (
        "blocked-twice",
        "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Its words: \"BLOCKED: the API key is missing\"",
    ),
    (
        "unfinished-claim",
        "The harness ended the run: Cline called the goal-complete tool, but its round ended aborted.",
    ),
    (
        "goal-cleared",
        "The harness ended the run: the goal is no longer in the state file and Cline never completed it.",
    ),
];

fn event(run: &str, n: u32, ty: &str, authority: &str, value: Value) -> Envelope {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MB2Q7K4D9XJ6C3E8F5{n:06}"), "runId": run, "seq": n, "ts": "2026-12-17T05:15:00Z",
        "type": ty, "authority": authority, "payload": {"kind": "inline", "value": value}
    });
    if authority == "agent" {
        v["agentId"] = json!("direct");
    }
    serde_json::from_value(v).unwrap()
}

/// A run on the Cline engine that a brake of `rule` ended with `text`, then, when `status` is given, the harness's own end of it
/// (`goal.status` and `run.completed` with that status).
fn view(run: &str, rule: &str, text: &str, files: Option<u64>, status: Option<&str>) -> RunView {
    let mut brake =
        json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": rule, "text": text});
    if let Some(n) = files {
        brake["filesChanged"] = json!(n);
    }
    let mut s = RunState::new(run);
    s.apply(event(
        run,
        1,
        "session.started",
        "harness",
        json!({"agentId": "direct", "engine": "cline", "modelId": "m"}),
    ));
    s.apply(event(
        run,
        2,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "goal-loop", "phase": "round", "rounds": 2, "status": "completed"}),
    ));
    s.apply(event(run, 3, "turn.progress", "agent", brake));
    if let Some(st) = status {
        s.apply(event(
            run,
            4,
            "goal.status",
            "harness",
            json!({"status": st, "phase": "delivering"}),
        ));
        s.apply(event(
            run,
            5,
            "run.completed",
            "harness",
            json!({"status": st, "outcome": "stopped_other", "label": "Cline stopped: the harness ended the run (x)", "detail": text}),
        ));
    }
    s.view()
}

fn card(
    run: &str,
    rule: &str,
    text: &str,
    files: Option<u64>,
    status: Option<&str>,
) -> Vec<String> {
    view(run, rule, text, files, status)
        .goal_brake
        .expect("a brake card")
        .lines(run, 76)
}

fn resume_line(run: &str) -> String {
    format!("ham resume {run}")
}

/// The card names `ham resume <run>` on a line of its own, and the uploads exception: `ham continue <run> '<...>'` with the same
/// `--attach`, after it.
fn names_resume_and_the_exception(lines: &[String], run: &str, what: &str) {
    let text = lines.join("\n");
    let resume_at = lines.iter().position(|l| l.trim() == resume_line(run));
    assert!(
        resume_at.is_some(),
        "{what}: no line `ham resume {run}`:\n{text}"
    );
    assert!(text.contains("--attach"), "{what}: no --attach:\n{text}");
    assert!(
        text.contains("uploaded"),
        "{what}: the exception does not say uploaded files:\n{text}"
    );
    let continue_at = lines
        .iter()
        .position(|l| l.trim() == format!("ham continue {run} '<what Cline should do next>'"));
    assert!(
        continue_at.is_some(),
        "{what}: no ham continue line for the exception:\n{text}"
    );
    assert!(
        resume_at < continue_at,
        "{what}: the resume command comes first:\n{text}"
    );
}

fn names_no_resume(lines: &[String], run: &str, what: &str) {
    let text = lines.join("\n");
    assert!(
        !text.contains("ham resume"),
        "{what}: resume advice:\n{text}"
    );
    assert!(
        text.contains(&format!("ham continue {run} '<what Cline should do next>'")),
        "{what}: no follow-up command:\n{text}"
    );
}

#[test]
fn i1423_the_card_of_each_no_progress_rule_names_ham_resume_and_the_uploads_exception() {
    for (rule, text) in NO_PROGRESS {
        // While the run is still ending (no status yet) and once it ended stalled.
        for status in [None, Some("stalled")] {
            let lines = card(RUN, rule, text, None, status);
            names_resume_and_the_exception(&lines, RUN, &format!("{rule} {status:?}"));
        }
    }
}

#[test]
fn i1423_a_no_progress_card_of_a_run_that_changed_no_file_keeps_the_no_code_words_before_resume() {
    let lines = card(
        RUN,
        "no-progress",
        NO_PROGRESS[1].1,
        Some(0),
        Some("stalled"),
    );
    let text = lines.join("\n");
    assert!(
        text.contains("Cline changed no file, so this run delivered no code."),
        "{text}"
    );
    let start = lines
        .iter()
        .position(|l| l.trim() == "To try again from the same start:")
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(lines[start + 1].trim(), resume_line(RUN), "{text}");
    names_resume_and_the_exception(&lines, RUN, "no-progress, no file");
}

#[test]
fn i1423_the_cards_of_rules_whose_run_stays_complete_give_no_resume_advice() {
    for (rule, text) in COMPLETE_RULES {
        for status in [None, Some("complete")] {
            let lines = card(RUN, rule, text, Some(3), status);
            names_no_resume(&lines, RUN, &format!("{rule} {status:?}"));
        }
    }
}

#[test]
fn i1423_a_no_progress_card_of_a_run_whose_status_is_complete_gives_no_resume_advice() {
    // A recorded cancel ends `complete` whatever the brake: the status the harness wrote wins over the rule.
    for (rule, text) in NO_PROGRESS {
        let lines = card(RUN, rule, text, Some(2), Some("complete"));
        names_no_resume(&lines, RUN, rule);
    }
}

#[test]
fn i1423_a_stalled_or_paused_status_wins_over_the_rule() {
    for status in ["stalled", "paused"] {
        let lines = card(RUN, "some-future-rule", "", None, Some(status));
        names_resume_and_the_exception(&lines, RUN, status);
    }
}

#[test]
fn i1423_the_issue_brake_text_gives_a_headline_with_no_cut_run_id() {
    for status in [None, Some("stalled")] {
        let v = view(ISSUE_RUN, "round-no-progress", ISSUE_TEXT, Some(1), status);
        let c = v.goal_brake.unwrap();
        assert!(!c.headline.contains('\u{2026}'), "{}", c.headline);
        assert_eq!(c.headline, ISSUE_FIRST);
        let lines = c.lines(ISSUE_RUN, 76);
        let text = lines.join("\n");
        assert!(!text.contains('\u{2026}'), "{text}");
        // Every place the run id begins holds the whole id: nothing cuts it.
        let stem = &ISSUE_RUN[..20];
        assert!(text.contains(ISSUE_RUN), "{text}");
        for (at, _) in text.match_indices(stem) {
            assert_eq!(
                text.get(at..at + ISSUE_RUN.len()),
                Some(ISSUE_RUN),
                "{text}"
            );
        }
        assert!(!text.contains("ham pull"), "{text}");
        names_resume_and_the_exception(&lines, ISSUE_RUN, "the issue's text");
    }
}

#[test]
fn i1423_a_newer_workers_next_sentence_leaves_the_headline_too() {
    let text = format!(
        "{ISSUE_FIRST} Next: ham resume {ISSUE_RUN}. CPU busy at 30 percent. Helper agents were open 4 minutes; 57 calls not counted."
    );
    let c = view(ISSUE_RUN, "round-no-progress", &text, None, None)
        .goal_brake
        .unwrap();
    assert_eq!(c.headline, ISSUE_FIRST);
}

#[test]
fn i1423_a_headline_that_must_be_cut_is_cut_at_a_word_and_never_inside_a_run_id() {
    // A first sentence longer than the headline's 160 characters, with a run id across the 160th character.
    let mut first =
        "The harness ended the run: Cline made no progress in 2 hours: a command was running"
            .to_string();
    while first.chars().count() < 145 {
        first.push_str(" and more");
    }
    first.push_str(&format!(" in run {RUN} and its records."));
    let at = first.find(RUN).unwrap();
    assert!(
        at < 159 && at + RUN.len() > 160,
        "the id spans the cut: {at}"
    );
    let c = view(RUN, "round-no-progress", &first, None, None)
        .goal_brake
        .unwrap();
    let h = &c.headline;
    assert!(h.chars().count() <= 160, "{h}");
    assert!(h.ends_with('\u{2026}'), "{h}");
    let kept = h.trim_end_matches('\u{2026}').trim_end();
    assert!(first.starts_with(kept), "{h}");
    assert_eq!(
        first[kept.len()..].chars().next(),
        Some(' '),
        "the cut falls between words: {h}"
    );
    assert!(!h.contains(&RUN[..4]), "no piece of the run id: {h}");
}

fn headline_of(text: &str) -> String {
    view(RUN, "round-no-progress", text, None, None)
        .goal_brake
        .unwrap()
        .headline
}

#[test]
fn i1423_a_headline_cut_where_a_space_falls_keeps_the_whole_word_before_it() {
    // The 160th character is a space: the words before it are kept whole.
    let mut text = "The harness ended the run: ".to_string();
    text.push_str(&"x ".repeat(65));
    text.push_str("xx");
    assert_eq!(text.chars().count(), 159);
    assert_eq!(text.chars().last(), Some('x'));
    text.push_str(" tail words after the cut.");
    let h = headline_of(&text);
    assert_eq!(h, format!("{}\u{2026}", &text[..159]), "{h}");
}

#[test]
fn i1423_a_headline_with_no_space_to_cut_at_is_cut_as_before() {
    let text = "A".repeat(200);
    let h = headline_of(&text);
    assert_eq!(h, format!("{}\u{2026}", "A".repeat(159)), "{h}");
}

#[test]
fn i1423_a_cut_at_a_word_that_drops_an_opening_quote_adds_no_closing_one() {
    // The quote opens with the word the cut leaves out, so the kept text holds no open quote.
    let mut text = "The harness ended the run: Cline called the goal-complete tool, but its round ended failed with the error".to_string();
    while text.chars().count() < 150 {
        text.push_str(" err");
    }
    text.push_str(" \"Bedrock-answered-503-the-model-is-overloaded\". Rule: unfinished-claim.");
    let c = view(RUN, "unfinished-claim", &text, None, None)
        .goal_brake
        .unwrap();
    let h = c.headline;
    assert!(h.chars().count() <= 160, "{h}");
    assert!(!h.contains('"'), "{h}");
    assert!(h.ends_with("err\u{2026}"), "{h}");
}

#[test]
fn i1423_a_quote_that_opens_in_the_last_word_is_left_out_whole() {
    // `"ab` ends at the 159th character and a space follows it: the cut at 160 keeps the open quote, so the card cuts one character shorter,
    // which drops the word with the quote and needs no closing one.
    let mut prefix = "The harness ended the run: ".to_string();
    prefix.push_str(&"x ".repeat(63));
    prefix.push_str("yy ");
    assert_eq!(prefix.chars().count(), 156);
    let text = format!("{prefix}\"ab cd\". Rule: unfinished-claim.");
    let h = view(RUN, "unfinished-claim", &text, None, None)
        .goal_brake
        .unwrap()
        .headline;
    assert_eq!(h, format!("{}\u{2026}", prefix.trim_end()), "{h}");
}
