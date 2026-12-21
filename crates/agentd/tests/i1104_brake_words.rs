//! Issue 1104: the detail of a stall the goal loop's rules end a run on names its rule word, and quotes the engine's `BLOCKED:` line
//! whole when it fits.
//!
//! * Every brake of the rules (`machine.rs`) names its rule word in a sentence of its own, `Rule: <word>.`, right after the first
//!   sentence. The run's label carries the first sentence only, so it is what it was; the client reads everything after `Its words:` as
//!   the engine's line, so the word stands before it.
//! * The quote of a `blocked-twice` stop keeps the whole line when the detail holds it (`MAX_DIRECT_DETAIL_CHARS`). A longer line is cut
//!   at a space and ends with an ellipsis; a line with no space in the room is cut where the room ends, with the ellipsis. A cut quote
//!   follows a sentence that names the engine's last message in EVIDENCE.md, which holds the whole line.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::machine::{Brake, Decision, Fp, Limits, Machine, Obs, Rule};
use agentd::direct::goal::rounds::RoundEnd;
use harness_protocol::direct::{DirectOutcome, MAX_DIRECT_DETAIL_CHARS};
use std::time::{Duration, Instant};

struct Clock(Instant);

impl Clock {
    fn new() -> Self {
        Self(Instant::now())
    }
    fn at(&self, s: u64) -> Instant {
        self.0 + Duration::from_secs(s)
    }
}

fn end(n: u64, status: &str, iterations: u32, text: &str) -> RoundEnd {
    RoundEnd {
        n,
        status: status.to_string(),
        iterations,
        text: text.to_string(),
        error: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn round(
    m: &mut Machine,
    c: &Clock,
    s: u64,
    n: u64,
    status: &str,
    iterations: u32,
    text: &str,
    fp: Fp,
) {
    m.observe(c.at(s), Obs::Start { n });
    m.observe(
        c.at(s),
        Obs::End {
            end: end(n, status, iterations, text),
            fp,
        },
    );
}

/// The rules' limits with the engine's name as a Cline run has it.
fn limits() -> Limits {
    Limits {
        who: "Cline",
        ..Limits::default()
    }
}

fn brake(d: Decision) -> Brake {
    match d {
        Decision::Brake(b) => b,
        other => panic!("expected a brake, got {other:?}"),
    }
}

/// The brake of two rounds that ended with `line`.
fn blocked(line: &str) -> Brake {
    let c = Clock::new();
    let mut m = Machine::new(limits());
    round(
        &mut m,
        &c,
        0,
        1,
        "completed",
        3,
        &format!("I looked.\n{line}\n"),
        Fp::Is("t1".into()),
    );
    round(
        &mut m,
        &c,
        1,
        2,
        "completed",
        1,
        &format!("{line}\n"),
        Fp::Same,
    );
    let b = brake(m.decide(c.at(2)));
    assert_eq!(b.rule, Rule::Blocked);
    b
}

/// The quoted line of a detail: what follows `Its words: "` up to the closing quote.
fn quoted(detail: &str) -> &str {
    let from = detail.find("Its words: \"").expect("a quote") + "Its words: \"".len();
    detail[from..].strip_suffix('"').expect("a closing quote")
}

/// A `BLOCKED:` line of about 300 characters, the length of the one the issue saw cut, with a code span and a test id in brackets.
fn long_line() -> String {
    let line = "BLOCKED: the issue's rules conflict for `tests/test_normal_resumed_run_held.py::test_a_fence_refusal_still_fails_closed[resumed-held]`: \
rule 4 asks that the fence refusal fail closed while rule 9 asks that a resumed run keep its hold, and both cannot hold in one change; \
a maintainer must pick one.";
    assert!(line.chars().count() > 280, "{}", line.chars().count());
    line.to_string()
}

#[test]
fn i1104_a_blocked_line_of_three_hundred_characters_is_quoted_whole() {
    let line = long_line();
    let b = blocked(&line);
    println!("{}", b.detail);
    assert_eq!(quoted(&b.detail), line, "{}", b.detail);
    assert!(
        b.detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS,
        "{}",
        b.detail
    );
}

#[test]
fn i1104_the_blocked_detail_names_its_rule_word_before_the_quote() {
    let b = blocked("BLOCKED: need the API key");
    assert_eq!(
        b.detail,
        "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Rule: blocked-twice. Its words: \"BLOCKED: need the API key\""
    );
}

#[test]
fn i1104_the_label_keeps_the_first_sentence_only() {
    let b = blocked(&long_line());
    assert_eq!(
        DirectOutcome::StoppedOther.label_for(Some(&b.detail)),
        "Cline stopped: the harness ended the run (Cline ended 2 rounds in a row with the same last line)"
    );
}

#[test]
fn i1104_a_line_longer_than_the_detail_holds_is_cut_at_a_space_with_an_ellipsis() {
    let line = format!(
        "BLOCKED: {}",
        "alpha beta gamma delta ".repeat(80).trim_end()
    );
    assert!(line.chars().count() > MAX_DIRECT_DETAIL_CHARS);
    let b = blocked(&line);
    assert!(
        b.detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS,
        "{}",
        b.detail.chars().count()
    );
    let q = quoted(&b.detail);
    let kept = q.strip_suffix('…').expect("an ellipsis ends a cut quote");
    assert!(line.starts_with(kept), "{q}");
    assert!(!kept.ends_with(' '), "{q}");
    assert_eq!(
        line[kept.len()..].chars().next(),
        Some(' '),
        "the cut is at a space: {q}"
    );
}

#[test]
fn i1104_a_long_line_with_no_space_is_cut_where_the_room_ends() {
    let line = format!("BLOCKED:{}", "x".repeat(1_400));
    let b = blocked(&line);
    assert_eq!(
        b.detail.chars().count(),
        MAX_DIRECT_DETAIL_CHARS,
        "{}",
        b.detail
    );
    let kept = quoted(&b.detail).strip_suffix('…').expect("an ellipsis");
    assert!(line.starts_with(kept));
}

/// The issue asks a cut quote to say where the whole line is: a sentence before `Its words:` names the engine's last message in
/// EVIDENCE.md, which holds the line whole (the line ends a round's text, at most `MAX_TEXT_CHARS` characters, and the summary keeps the last
/// `MAX_CLINE_MESSAGE_CHARS` of the message). A quote the detail holds whole has no such sentence.
#[test]
fn i1104_a_cut_quote_names_where_the_whole_line_is() {
    let line = format!(
        "BLOCKED: {}",
        "alpha beta gamma delta ".repeat(80).trim_end()
    );
    let b = blocked(&line);
    let (before, _) = b.detail.split_once("Its words:").expect("a quote");
    assert!(
        before.ends_with(
            "Rule: blocked-twice. The quote is cut; Cline's last message in EVIDENCE.md holds the whole line. "
        ),
        "{}",
        b.detail
    );
    assert!(quoted(&b.detail).ends_with('…'), "{}", b.detail);
    assert!(
        b.detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS,
        "{}",
        b.detail.chars().count()
    );
    for whole in [long_line(), "BLOCKED: need the API key".to_string()] {
        let d = blocked(&whole).detail;
        assert!(!d.contains("is cut"), "{d}");
        assert!(!d.contains("EVIDENCE.md"), "{d}");
    }
}

fn names_its_word(b: &Brake) {
    let word = format!(" Rule: {}.", b.rule.word());
    assert!(b.detail.contains(&word), "{}", b.detail);
    let first_end = b.detail.find(". ").map_or(b.detail.len(), |i| i + 1);
    assert!(
        b.detail[first_end..]
            .trim_start()
            .starts_with(word.trim_start()),
        "the word follows the first sentence: {}",
        b.detail
    );
}

#[test]
fn i1104_a_text_only_stall_names_its_rule_word() {
    let c = Clock::new();
    let mut m = Machine::new(limits()).with_base(Some("t0".into()));
    round(
        &mut m,
        &c,
        0,
        1,
        "completed",
        5,
        "I did the work.",
        Fp::Is("t1".into()),
    );
    let mut s = 1;
    let b = loop {
        s += 1;
        round(
            &mut m,
            &c,
            s,
            s,
            "completed",
            1,
            "Not sure yet; checking.",
            Fp::Same,
        );
        if let Decision::Brake(b) = m.decide(c.at(s)) {
            break b;
        }
        assert!(s < 20, "no brake");
    };
    assert_eq!(b.rule, Rule::TextOnly);
    names_its_word(&b);
}

#[test]
fn i1104_a_no_progress_stall_names_its_rule_word() {
    let c = Clock::new();
    let mut m = Machine::new(limits()).with_base(Some("t0".into()));
    round(
        &mut m,
        &c,
        0,
        1,
        "completed",
        5,
        "I did the work.",
        Fp::Is("t1".into()),
    );
    let mut s = 1;
    let b = loop {
        s += 1;
        round(
            &mut m,
            &c,
            s,
            s,
            "completed",
            4,
            "Ran the checks again.",
            Fp::Same,
        );
        if let Decision::Brake(b) = m.decide(c.at(s)) {
            break b;
        }
        assert!(s < 20, "no brake");
    };
    assert_eq!(b.rule, Rule::NoProgress);
    names_its_word(&b);
}

#[test]
fn i1104_both_unfinished_claims_name_their_rule_word() {
    for (status, text) in [("aborted", "Goal marked complete."), ("completed", "  ")] {
        let c = Clock::new();
        let mut m = Machine::new(limits());
        round(
            &mut m,
            &c,
            0,
            1,
            "completed",
            4,
            "I did the work.",
            Fp::Is("t1".into()),
        );
        m.observe(c.at(1), Obs::Start { n: 2 });
        m.observe(c.at(2), Obs::Candidate { summary: None });
        m.observe(
            c.at(3),
            Obs::End {
                end: end(2, status, 5, text),
                fp: Fp::Same,
            },
        );
        let b = brake(m.decide(c.at(4)));
        assert_eq!(b.rule, Rule::Unfinished);
        names_its_word(&b);
    }
}

#[test]
fn i1104_a_dead_loop_names_its_rule_word() {
    let c = Clock::new();
    let mut m = Machine::new(limits());
    round(
        &mut m,
        &c,
        0,
        1,
        "completed",
        4,
        "I did the work.",
        Fp::Is("t1".into()),
    );
    assert_eq!(m.decide(c.at(15)), Decision::Kick);
    m.kicked(c.at(15));
    assert_eq!(m.decide(c.at(30)), Decision::Kick);
    m.kicked(c.at(30));
    // Issue 1439: the machine no longer takes the dead-loop brake: the loop gets the checks of the goal card. The rule keeps its word
    // (`every_rule_has_its_own_short_word_for_events_and_logs` in `direct_goal_machine.rs`).
    assert_eq!(m.decide(c.at(45)), Decision::Checks);
    assert_eq!(Rule::DeadLoop.word(), "dead-loop");
}

#[test]
fn i1104_a_cleared_goal_names_its_rule_word() {
    let c = Clock::new();
    let mut m = Machine::new(limits());
    round(
        &mut m,
        &c,
        0,
        1,
        "completed",
        4,
        "I did the work.",
        Fp::Is("t1".into()),
    );
    m.goal_seen(c.at(1), false);
    m.goal_seen(c.at(4), false);
    let b = brake(m.decide(c.at(4)));
    assert_eq!(b.rule, Rule::Cleared);
    names_its_word(&b);
}
