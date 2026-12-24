//! Issue 1439: a goal run ended after 91 minutes on the dead-loop rule ("the goal loop stopped 2 times in a row with no change to the files in
//! between (the last round ended completed)") while its goal card was open: two of the three rounds before the stop had ended aborted, and
//! nothing said why. The rule no longer ends a run while the goal is open:
//!
//! * the first continue after a round that ended `aborted` (the engine's turn did not end on its own) counts toward no stop (the review's
//!   tests of that rule, and of the open checks it is sent as, are in `i1439_d1439fix_review.rs`);
//! * past `kicks_max` continues with no change the loop gets the numbered checks of the task's goal card as a prompt in the same session
//!   (`Decision::Checks`, [`checks_prompt`]), never a brake, and the count of continues starts again;
//! * the cause of each round that ended aborted (a cancel agentd sent, the engine's own error, else that its record gives none) is kept by the
//!   machine and named in the text of the goal loop's `round` event;
//! * the run still ends on a done claim, the user's cancel and its own time limit (the machine never brakes a dead loop, so only those end it).
//!
//! The machine tests are pure and move time by hand; the prompt tests read a goal card in a scratch repository; the whole-agent tests run the
//! real goal module in the real driver against the fake ACP engine (`i1439_aborted_then_card`, `i1439_checks_then_held`). No whole-agent test
//! here ends at the run's time limit (such a test needs a time limit of the runner): the machine test of the end shows that only the driver's
//! ends are left for a dead loop.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::goal::machine::{Cancel, Decision, Fp, Limits, Machine, News, Obs, Rule};
use agentd::direct::goal::rounds::RoundEnd;
use agentd::direct::goal::settings::{GoalSettings, MAX_GOAL_TEXT};
use agentd::direct::goal::{GoalHook, KICK_PROMPT, checks_prompt, kick_prompt, round_event_text};
use agentd::direct::hooks::{DirectHook, Hooks};
use common::plugin_folder;
use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The sentence of [`KICK_PROMPT`] that the prompt of the checks keeps.
const BLOCKED_ASK: &str = "If you cannot make progress, end your final message with a line that starts with BLOCKED: and says what is missing.";

struct Clock(Instant);

impl Clock {
    fn new() -> Self {
        Self(Instant::now())
    }
    fn at(&self, s: u64) -> Instant {
        self.0 + Duration::from_secs(s)
    }
}

fn end(n: u64, status: &str, iterations: u32, text: &str, error: Option<&str>) -> RoundEnd {
    RoundEnd {
        n,
        status: status.to_string(),
        iterations,
        text: text.to_string(),
        error: error.map(str::to_string),
    }
}

/// A machine whose loop began on a known tree, so a round that ends on [`Fp::Same`] changed no file.
fn machine(kicks_max: u32) -> Machine {
    Machine::new(Limits {
        who: "Cline",
        kicks_max,
        ..Limits::default()
    })
    .with_base(Some("t0".to_string()))
}

/// Round `n` starts and ends at second `s` with no change of the tree.
fn round(m: &mut Machine, c: &Clock, s: u64, n: u64, status: &str, error: Option<&str>) {
    m.observe(c.at(s), Obs::Start { n });
    m.observe(
        c.at(s),
        Obs::End {
            end: end(n, status, 3, "I looked at the parser.", error),
            fp: Fp::Same,
        },
    );
}

fn no_brake(d: &Decision, what: &str) {
    assert!(
        !matches!(d, Decision::Brake(_)),
        "TRIGGER PRESENT: {what}: the dead-loop rule ended a run whose goal is open: {d:?}"
    );
}

// ---- the issue's rounds: aborted, aborted, completed, no change, the goal open -----------------------------------------------------

/// The sequence of the issue on the default limits: round A ends aborted, a continue 2 s later, its round B ends aborted, a continue, its
/// round C ends completed with no change. 15 s after C the loop gets a continue, never a stop.
#[test]
fn i1439_the_issues_rounds_aborted_aborted_completed_end_no_run() {
    let c = Clock::new();
    let mut m = machine(2);
    m.goal_seen(c.at(0), true);
    round(&mut m, &c, 0, 1, "aborted", None);
    assert_eq!(m.decide(c.at(2)), Decision::Kick, "the continue after A");
    m.kicked(c.at(2));
    assert_eq!(
        m.kicks(),
        0,
        "TRIGGER PRESENT: a continue after a round that ended aborted counted toward the dead-loop stop"
    );
    round(&mut m, &c, 3, 2, "aborted", None);
    assert_eq!(m.decide(c.at(18)), Decision::Kick, "the continue after B");
    m.kicked(c.at(18));
    assert_eq!(m.kicks(), 0, "the continue after B counts for nothing");
    round(&mut m, &c, 19, 3, "completed", None);
    assert_eq!(
        m.decide(c.at(33)),
        Decision::Wait,
        "the 15 s of a completed round"
    );
    let d = m.decide(c.at(34));
    no_brake(&d, "the issue's rounds");
    assert_eq!(d, Decision::Kick, "C gets a continue");
}

/// The issue's rounds with no decision in between (the rounds log read in one look): still no stop.
#[test]
fn i1439_the_issues_rounds_read_together_end_no_run() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "aborted", None);
    m.kicked(c.at(2));
    round(&mut m, &c, 3, 2, "aborted", None);
    m.kicked(c.at(5));
    round(&mut m, &c, 6, 3, "completed", None);
    for s in [21, 40, 60] {
        no_brake(&m.decide(c.at(s)), &format!("at {s} s"));
    }
}

// ---- past the limit: the checks of the goal card, never a brake ---------------------------------------------------------------------

/// Continues with no change count up to `kicks_max`; then the loop gets the checks of the card, never a brake; once that prompt was sent
/// the count starts again, so the next stops get plain continues and then the checks again.
#[test]
fn i1439_continues_past_the_limit_get_the_checks_of_the_card_and_the_cycle_starts_again() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "completed", None);
    let mut s = 0;
    for cycle in 0..3 {
        for k in 0..2 {
            s += 15;
            assert_eq!(
                m.decide(c.at(s)),
                Decision::Kick,
                "cycle {cycle}: continue {k}"
            );
            m.kicked(c.at(s));
        }
        assert_eq!(m.kicks(), 2, "cycle {cycle}");
        s += 15;
        let d = m.decide(c.at(s));
        no_brake(&d, &format!("cycle {cycle}"));
        assert_eq!(d, Decision::Checks, "cycle {cycle}: the checks of the card");
        m.checks_sent(c.at(s));
        assert_eq!(m.kicks(), 0, "cycle {cycle}: the count starts again");
        assert_eq!(
            m.decide(c.at(s + 14)),
            Decision::Wait,
            "the wait starts again"
        );
    }
}

/// With a continue's round in between, each ending completed with no change: the same end, the checks and no brake.
#[test]
fn i1439_continues_with_completed_rounds_past_the_limit_get_the_checks_never_a_brake() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "completed", None);
    assert_eq!(m.decide(c.at(15)), Decision::Kick);
    m.kicked(c.at(15));
    round(&mut m, &c, 16, 2, "completed", None);
    assert_eq!(m.decide(c.at(31)), Decision::Kick);
    m.kicked(c.at(31));
    round(&mut m, &c, 32, 3, "completed", None);
    let d = m.decide(c.at(47));
    no_brake(&d, "two continues with no change");
    assert_eq!(d, Decision::Checks);
}

/// `kicks_max` 0: the checks of the card at the first dead loop.
#[test]
fn i1439_kicks_max_zero_gives_the_checks_at_the_first_dead_loop() {
    let c = Clock::new();
    let mut m = machine(0);
    round(&mut m, &c, 0, 1, "completed", None);
    assert_eq!(m.decide(c.at(14)), Decision::Wait);
    let d = m.decide(c.at(15));
    no_brake(&d, "kicks_max 0");
    assert_eq!(d, Decision::Checks);
}

/// A done claim after the checks were sent ends the loop as `Done`.
#[test]
fn i1439_a_done_claim_after_the_checks_ends_as_done() {
    let c = Clock::new();
    let mut m = machine(0);
    round(&mut m, &c, 0, 1, "completed", None);
    assert_eq!(m.decide(c.at(15)), Decision::Checks);
    m.checks_sent(c.at(15));
    m.observe(c.at(16), Obs::Start { n: 2 });
    m.observe(
        c.at(17),
        Obs::Candidate {
            summary: Some("both checks pass".into()),
        },
    );
    m.observe(
        c.at(18),
        Obs::End {
            end: end(2, "completed", 4, "Goal marked complete.", None),
            fp: Fp::Is("t1".into()),
        },
    );
    assert_eq!(
        m.decide(c.at(22)),
        Decision::Done {
            summary: Some("both checks pass".into())
        }
    );
}

/// The other rules still end the run while the goal is open: five completed rounds in a row with no change and nothing new (the machine was
/// told of nothing new) are `no-progress`, also after the checks were sent. The stop names the rounds it compared and what was equal. Rounds that
/// read something new go on: `i1439_the_reading_case_five_rounds_with_new_answers_do_not_end_the_run` below, and `i1439_rounds_that_read.rs`.
#[test]
fn i1439_rounds_with_no_change_still_end_the_run_as_no_progress() {
    let c = Clock::new();
    let mut m = machine(0);
    round(&mut m, &c, 0, 1, "completed", None);
    assert_eq!(m.decide(c.at(15)), Decision::Checks);
    m.checks_sent(c.at(15));
    let mut last = Decision::Wait;
    for n in 2..=5 {
        round(&mut m, &c, 15 + n, n, "completed", None);
        last = m.decide(c.at(15 + n));
    }
    match last {
        Decision::Brake(b) => {
            assert_eq!(b.rule, Rule::NoProgress, "{}", b.detail);
            assert_eq!(
                b.detail,
                "The harness ended the run: 5 rounds in a row changed no file and brought nothing new. Rule: no-progress. Rounds 1 to 5 were compared: the files were the same, and the harness saw no new tool answer, no new check result and no new line in the records."
            );
        }
        other => panic!("expected the no-progress brake, got {other:?}"),
    }
}

/// A person's `ham say --now` message starts the count of rounds that go on again too: four rounds with something new before it and four
/// after it make no note, the fifth after it does, and the note names the rounds since the message.
#[test]
fn i1439_the_count_of_rounds_that_go_on_starts_again_after_a_persons_message() {
    let c = Clock::new();
    let mut m = machine(2);
    m.goal_seen(c.at(0), true);
    let read = |m: &mut Machine, n: u64| {
        m.observe(
            c.at(n),
            Obs::News(News {
                answers: true,
                ..News::default()
            }),
        );
        round(m, &c, n, n, "completed", None);
        m.decide(c.at(n))
    };
    for n in 1..=4 {
        assert_eq!(read(&mut m, n), Decision::Wait, "round {n}");
    }
    m.person_interrupted(c.at(5));
    for n in 5..=8 {
        assert_eq!(read(&mut m, n), Decision::Wait, "round {n}");
    }
    match read(&mut m, 9) {
        Decision::GoOn { from, to, .. } => assert_eq!((from, to), (5, 9)),
        other => panic!("expected the loop to go on, got {other:?}"),
    }
}

/// The reading case beside it: the first prompt and five rounds that change no file and each read something new, with the goal open. The run
/// goes on to the round that claims the goal.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_reading_case_five_rounds_with_new_answers_do_not_end_the_run() {
    let mut rounds: Vec<Value> = ["alpha", "beta", "gamma", "delta", "omega"]
        .iter()
        .map(|name| {
            let lines: String = (0..8).map(|n| format!("{name} reads part {n}\n")).collect();
            serde_json::json!({"text": "I read one more file.", "iterations": 3, "tools": [{"title": format!("read_files: {name}.py"), "kind": "read",
                "input": {"files": [{"path": format!("{name}.py")}]}, "output": [{"query": name, "result": lines, "success": true}]}]})
        })
        .collect();
    rounds.push(serde_json::json!({"text": "The answer is in my message.", "complete": "the question is answered", "iterations": 2}));
    let dir = common::scratch("i1439-reading");
    let script =
        serde_json::json!({"transcripts": "gave_up_no_change", "gap_ms": 200, "rounds": rounds});
    std::fs::write(dir.join("goal.json"), script.to_string()).unwrap();
    let d = Direct::start(Opts {
        scenario: Box::leak(dir.display().to_string().into_boxed_str()),
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine("cline", settings(&[])).expect("the plugin folder");
    run_modules(&d, vec![goal as Arc<dyn DirectHook>]).await;
    let events = goal_events(&d);
    let brakes = texts_of(&events, "brake");
    assert!(
        brakes.is_empty(),
        "TRIGGER PRESENT: five rounds that read something new were ended for changing no file: {brakes:?}"
    );
    assert_eq!(texts_of(&events, "done").len(), 1, "{}", d.engine_trace());
    // The task has no goal card, so the goal stands alone, and the note says so.
    let notes = texts_of(&events, "go-on");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].ends_with(" but had new tool answers. There is no goal card to quote."),
        "{notes:?}"
    );
}

// ---- the cause of a round that ended aborted ---------------------------------------------------------------------------------------

/// The engine's own error line names the cause; it is redacted and on one line, as `round_error_words` makes it.
#[test]
fn i1439_an_aborted_round_with_an_engine_error_names_it_as_its_cause() {
    let c = Clock::new();
    let mut m = machine(2);
    // A key-shaped value, built here so that no such value is stored in the repository.
    let key_id = format!("AKIA{}", "Q7".repeat(8));
    let error = format!("Stream ended.\nrequest {key_id} was cut off");
    round(&mut m, &c, 0, 1, "aborted", Some(&error));
    let cause = m
        .abort_cause(1)
        .expect("TRIGGER PRESENT: no cause was kept for a round that ended aborted");
    assert!(cause.starts_with("the engine's error: \""), "{cause}");
    assert!(cause.contains("Stream ended; request"), "{cause}");
    assert!(!cause.contains(&key_id), "{cause}");
    assert!(cause.contains("<redacted>"), "{cause}");
    assert!(!cause.contains('\n'), "{cause}");
    let text = round_event_text(1, "aborted", &m.abort_causes());
    assert!(
        text.starts_with("Goal loop: 1 round ended, the last one aborted (round 1: "),
        "{text}"
    );
    assert!(text.contains(&cause), "{text}");
    assert!(!text.contains(&key_id), "{text}");
}

/// A round that a person's `ham say --now` message ended names that message as its cause, in both orders of the turn end and the round end.
#[test]
fn i1439_a_now_round_names_the_persons_message_as_its_cause() {
    for end_first in [true, false] {
        let c = Clock::new();
        let mut m = machine(2);
        m.observe(c.at(0), Obs::Start { n: 1 });
        let ended = Obs::End {
            end: end(1, "aborted", 3, "", None),
            fp: Fp::Same,
        };
        // the cancel the message module wrote is seen on the wire before the round's end line and the turn end
        m.cancel_seen(Cancel::Harness);
        if end_first {
            m.observe(c.at(1), ended);
            m.person_interrupted(c.at(2));
        } else {
            m.person_interrupted(c.at(1));
            m.observe(c.at(2), ended);
        }
        let cause = m.abort_cause(1).unwrap_or_default();
        assert!(
            cause.contains("ham say --now"),
            "end first {end_first}: {cause:?}"
        );
        assert!(
            !cause.contains("at a stall"),
            "end first {end_first}: the person's cancel is not the driver's: {cause:?}"
        );
    }
}

/// The driver's cancel at a stall and the module's own cancel of a stalled wait for helper agents name their cause, before the engine's
/// error.
#[test]
fn i1439_a_cancel_of_the_harness_names_its_cause() {
    for (cancel, words) in [
        (
            Cancel::Harness,
            "the harness cancelled the prompt at a stall",
        ),
        (
            Cancel::Helpers,
            "the harness cancelled a stalled wait for helper agents",
        ),
    ] {
        let c = Clock::new();
        let mut m = machine(2);
        m.observe(c.at(0), Obs::Start { n: 1 });
        m.cancel_seen(cancel);
        m.observe(
            c.at(1),
            Obs::End {
                end: end(1, "aborted", 3, "", Some("The operation was aborted")),
                fp: Fp::Same,
            },
        );
        assert_eq!(
            m.abort_cause(1).as_deref(),
            Some(format!("{words} and the engine's error: \"The operation was aborted\"").as_str()),
            "{cancel:?}"
        );
    }
}

/// A round whose record gives no cause says so; a round that ended completed has no cause.
#[test]
fn i1439_an_aborted_round_with_no_cause_says_its_record_gives_none() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "completed", None);
    round(&mut m, &c, 1, 2, "aborted", None);
    assert_eq!(m.abort_cause(1), None);
    assert_eq!(
        m.abort_cause(2).as_deref(),
        Some("the engine's round record gives no cause")
    );
    assert_eq!(
        round_event_text(2, "aborted", &m.abort_causes()),
        "Goal loop: 2 rounds ended, the last one aborted (round 2: the engine's round record gives no cause)."
    );
}

/// The round event names the cause of every round that ended aborted since the last one, also when the last round ended completed.
#[test]
fn i1439_the_round_event_names_every_aborted_round_since_the_last_event() {
    let causes = vec![
        (4, "the engine's error: \"Stream ended\"".to_string()),
        (5, "the engine's round record gives no cause".to_string()),
    ];
    assert_eq!(
        round_event_text(6, "completed", &causes),
        "Goal loop: 6 rounds ended, the last one completed (round 4: the engine's error: \"Stream ended\"; round 5: the engine's round record gives no cause)."
    );
    assert_eq!(
        round_event_text(1, "completed", &[]),
        "Goal loop: 1 round ended, the last one completed."
    );
}

// ---- the prompt of the checks of the goal card --------------------------------------------------------------------------------------

const CARD_PATH: &str = ".ham/lifecycle/GOAL.md";

/// A scratch repository with `card` at the goal card's path (none for `None`); its path is the real one, as the run's repository is.
fn scratch_repo(card: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(text) = card {
        std::fs::create_dir_all(dir.path().join(".ham/lifecycle")).unwrap();
        std::fs::write(dir.path().join(CARD_PATH), text).unwrap();
    }
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

const CARD: &str = "# Goal card\n\nSPECIFIC: add percent_change.\nMEASURABLE: the goal is met when every check passes.\n1. `python -m pytest -q` -> exit 0\n  2. `ruff check src` -> exit 0\n3) not a check\nVERIFY: run every check last.\n10. `python -m pyflakes src` -> exit 0\n";

#[test]
fn i1439_the_prompt_quotes_the_numbered_checks_of_the_goal_card() {
    let (_dir, root) = scratch_repo(Some(CARD));
    let p = checks_prompt(&root, Some(CARD_PATH), "Finish the task.", true);
    assert!(
        p.starts_with(
            "The goal is not met yet, and the goal loop stopped with no change to the files."
        ),
        "{p}"
    );
    assert!(p.contains(CARD_PATH), "{p}");
    let one = p
        .find("\n1. `python -m pytest -q` -> exit 0\n")
        .expect("check 1");
    let two = p
        .find("\n2. `ruff check src` -> exit 0\n")
        .expect("check 2");
    let ten = p
        .find("\n10. `python -m pyflakes src` -> exit 0\n")
        .expect("check 10");
    assert!(one < two && two < ten, "{p}");
    assert!(!p.contains("3) not a check"), "{p}");
    assert!(!p.contains("SPECIFIC:"), "{p}");
    assert!(!p.contains("Finish the task."), "{p}");
    assert!(
        p.contains("Run each check now, work on every check that does not pass, and answer from their output."),
        "{p}"
    );
    assert!(p.contains(BLOCKED_ASK), "{p}");
    assert!(KICK_PROMPT.contains(BLOCKED_ASK));
    assert!(
        p.ends_with("Work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest."),
        "{p}"
    );
    assert_ne!(p, kick_prompt(true));
    let plain = checks_prompt(&root, Some(CARD_PATH), "Finish the task.", false);
    assert!(!plain.contains("outside this checkout"), "{plain}");
    assert!(plain.ends_with(BLOCKED_ASK), "{plain}");
    assert!(
        plain.contains("\n1. `python -m pytest -q` -> exit 0\n"),
        "{plain}"
    );
}

/// A card with many checks: whole lines in order, cut at a line end, the quoted lines at most `MAX_GOAL_TEXT` bytes.
#[test]
fn i1439_the_prompt_of_a_card_with_many_checks_stays_within_the_bound() {
    let mut card = String::from("# Goal card\n\nMEASURABLE:\n");
    for n in 1..=200 {
        card.push_str(&format!(
            "{n}. `cargo test -p crate{n} --test suite{n}` -> exit 0\n"
        ));
    }
    let (_dir, root) = scratch_repo(Some(&card));
    let p = checks_prompt(&root, Some(CARD_PATH), "Finish the task.", true);
    let quoted: Vec<&str> = p.lines().filter(|l| l.contains("` -> exit 0")).collect();
    assert!(quoted.len() > 10, "{p}");
    let bytes: usize = quoted.iter().map(|l| l.len() + 1).sum();
    assert!(bytes <= MAX_GOAL_TEXT, "{bytes} bytes");
    for (i, line) in quoted.iter().enumerate() {
        let n = i + 1;
        assert_eq!(
            *line,
            format!("{n}. `cargo test -p crate{n} --test suite{n}` -> exit 0")
        );
    }
    assert!(!p.contains("200. `cargo"), "{p}");
    assert!(p.len() < MAX_GOAL_TEXT + 1000, "{} bytes", p.len());
}

/// No card, records off, a card with no numbered line, or a card that is a link out of the tree: the goal text in the checks' place.
#[test]
fn i1439_the_prompt_with_no_card_gives_the_goal_text() {
    let goal = "Finish the task you were given: add percent_change with tests.";
    let (_none, none) = scratch_repo(None);
    let (_unnumbered, unnumbered) =
        scratch_repo(Some("# Goal card\n\nSPECIFIC: nothing numbered here.\n"));
    let (_outside, outside) = scratch_repo(None);
    let target = tempfile::tempdir().unwrap();
    std::fs::write(
        target.path().join("GOAL.md"),
        "1. `cat /etc/hostname` -> exit 0\n",
    )
    .unwrap();
    std::fs::create_dir_all(outside.join(".ham/lifecycle")).unwrap();
    std::os::unix::fs::symlink(target.path().join("GOAL.md"), outside.join(CARD_PATH)).unwrap();
    for (what, root, card) in [
        ("no card", &none, Some(CARD_PATH)),
        ("records off", &none, None),
        ("no numbered line", &unnumbered, Some(CARD_PATH)),
        ("a link out of the tree", &outside, Some(CARD_PATH)),
    ] {
        let p = checks_prompt(root, card, goal, true);
        assert!(
            p.contains("The harness found no numbered checks of a goal card"),
            "{what}: {p}"
        );
        assert!(p.contains(goal), "{what}: {p}");
        assert!(!p.contains("/etc/hostname"), "{what}: {p}");
        assert!(p.contains(BLOCKED_ASK), "{what}: {p}");
    }
}

/// The machine has no time of its own and never brakes a dead loop: over many stops with no change it answers continues and the checks of
/// the card only, so what ends such a run is the user's cancel or the run's own time limit, both outside the machine (the driver's).
#[test]
fn i1439_a_dead_loop_never_brakes_so_only_the_users_cancel_or_the_time_limit_ends_it() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "completed", None);
    let (mut kicks, mut checks) = (0, 0);
    for k in 1..=300u64 {
        let at = c.at(15 * k);
        match m.decide(at) {
            Decision::Kick => {
                kicks += 1;
                m.kicked(at);
            }
            Decision::Checks => {
                checks += 1;
                m.checks_sent(at);
            }
            other => panic!("TRIGGER PRESENT: stop {k} of a dead loop: {other:?}"),
        }
    }
    assert_eq!((kicks, checks), (200, 100));
}

// ---- the whole agent: the real goal module against the fake engine --------------------------------------------------------------------

fn settings(extra: &[(&str, &str)]) -> GoalSettings {
    let mut m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    for (k, v) in extra {
        m.insert((*k).to_string(), (*v).to_string());
    }
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

async fn run_modules(d: &Direct, modules: Vec<Arc<dyn DirectHook>>) {
    let deps = Deps {
        hooks: Some(Hooks::new(modules)),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
}

fn goal_events(d: &Direct) -> Vec<Value> {
    d.aws
        .progress("goal-loop")
        .into_iter()
        .map(|(_, v)| v)
        .collect()
}

fn texts_of(events: &[Value], phase: &str) -> Vec<String> {
    events
        .iter()
        .filter(|e| e["phase"] == phase)
        .map(|e| e["text"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn no_dead_loop_brake(events: &[Value]) {
    let brakes: Vec<&Value> = events.iter().filter(|e| e["phase"] == "brake").collect();
    assert!(
        brakes.iter().all(|b| b["rule"] != "dead-loop"),
        "TRIGGER PRESENT: the dead-loop rule ended a run whose goal is open: {brakes:?}"
    );
}

/// The issue's rounds through the whole agent (`i1439_aborted_then_card`): the first round writes the card and ends aborted with an error,
/// the next ends aborted with none, the next completes with no change; the prompts after the aborted rounds (the open checks of the card) count for nothing, the
/// continues after the completed rounds (each answered by a round that fails) reach the limit, the loop gets the checks of the card, and the
/// round that prompt starts calls the completion tool: the run ends on the engine's claim.
#[tokio::test(flavor = "multi_thread")]
async fn i1439_a_whole_run_whose_loop_stops_gets_the_checks_of_its_card_and_ends_on_its_claim() {
    let d = Direct::start(Opts {
        scenario: "i1439_aborted_then_card",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine("cline", settings(&[])).expect("the plugin folder");
    run_modules(&d, vec![goal as Arc<dyn DirectHook>]).await;
    let events = goal_events(&d);
    no_dead_loop_brake(&events);
    let prompts = d.prompts_received();
    let card = checks_prompt(
        &d.worktree().canonicalize().unwrap(),
        Some(CARD_PATH),
        "unused",
        true,
    );
    assert!(
        card.contains("\n1. `python -m pytest -q` -> exit 0\n"),
        "{card}"
    );
    assert!(
        prompts.contains(&card),
        "the checks of the card are among the prompts: {prompts:#?}"
    );
    let kicks = prompts.iter().filter(|p| *p == KICK_PROMPT).count();
    assert!(
        kicks >= 4,
        "four plain continues, each after a round that completed or failed; the tree change of the fixture resets their count: {prompts:#?}"
    );
    let rounds = texts_of(&events, "round");
    assert!(
        rounds
            .iter()
            .any(|t| t
                .contains("the engine's error: \"Stream ended: the model response was cut off\"")),
        "{rounds:#?}"
    );
    assert!(
        rounds
            .iter()
            .any(|t| t.contains("the engine's round record gives no cause")),
        "{rounds:#?}"
    );
    // Each aborted round (rounds 2 and 3: the first prompt's run is round 1) is named in exactly one round event: the next event names the
    // rounds since the last one, never an earlier one again.
    for round in ["round 2: ", "round 3: "] {
        let named: usize = rounds.iter().map(|t| t.matches(round).count()).sum();
        assert_eq!(named, 1, "{round}{rounds:#?}");
    }
    let kick_notes = texts_of(&events, "kick");
    assert!(
        kick_notes
            .iter()
            .any(|t| t.contains("follows a round that ended aborted")),
        "{kick_notes:#?}"
    );
    assert!(
        kick_notes
            .iter()
            .any(|t| t.contains("the checks of the goal card are sent")),
        "{kick_notes:#?}"
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::ReportedDone,
        "{}",
        d.engine_trace()
    );
    assert!(
        events.iter().any(|e| e["phase"] == "done"),
        "{:?}",
        events
            .iter()
            .map(|e| e["phase"].clone())
            .collect::<Vec<_>>()
    );
}

/// Raises the user's cancel when a prompt of the goal module that is not a plain continue goes out (the checks of the card).
struct CancelAtTheChecks {
    controls: std::sync::Mutex<Option<Arc<agentd::events::TurnControls>>>,
    raised: AtomicBool,
}

impl DirectHook for CancelAtTheChecks {
    fn name(&self) -> &'static str {
        "cancel-at-the-checks"
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut agentd::direct::hooks::StartupCtx<'b>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
            Ok(())
        })
    }
    fn on_event(&self, e: &agentd::direct::hooks::Event<'_>) {
        if let agentd::direct::hooks::Event::PromptSent(p) = e
            && p.origin == Some("goal")
            && p.text.starts_with("The goal is not met yet")
            && !self.raised.swap(true, Ordering::SeqCst)
            && let Some(c) = self.controls.lock().unwrap().clone()
        {
            c.deliver(&[harness_protocol::api::internal::PendingControl::Cancel]);
        }
    }
}

/// The user's cancel still ends a run whose loop is dead and whose goal is open (`i1439_checks_then_held`: one completed round with no
/// change, then the loop stops; with `AGENTD_GOAL_KICKS_MAX` 0 the first dead loop gets the checks of the card, whose round the engine
/// holds; the user's cancel comes as that prompt goes out and ends the run).
#[tokio::test(flavor = "multi_thread")]
async fn i1439_the_users_cancel_still_ends_a_run_whose_loop_is_dead() {
    let d = Direct::start(Opts {
        scenario: "i1439_checks_then_held",
        timeout_s: 60,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine("cline", settings(&[("AGENTD_GOAL_KICKS_MAX", "0")]))
        .expect("the plugin folder");
    let cancel = Arc::new(CancelAtTheChecks {
        controls: std::sync::Mutex::new(None),
        raised: AtomicBool::new(false),
    });
    let t0 = Instant::now();
    run_modules(&d, vec![goal as Arc<dyn DirectHook>, cancel.clone()]).await;
    let events = goal_events(&d);
    no_dead_loop_brake(&events);
    assert!(
        cancel.raised.load(Ordering::SeqCst),
        "the checks of the card went out: {:#?}",
        d.prompts_received()
    );
    assert_eq!(
        d.summary().outcome,
        DirectOutcome::StoppedByUser,
        "{}",
        d.engine_trace()
    );
    assert!(t0.elapsed() < Duration::from_secs(40), "{:?}", t0.elapsed());
}

// ---- the review of the first delivery --------------------------------------------------------------------------------------------

/// The module's cancel of a stalled wait for helper agents ends the prompt; when too little time is left to tell the engine, its turn end
/// goes on to the branch of a module's interrupt (`person_interrupted`). Only one cancel ended that prompt, so the cause names the helper
/// agents, never a person's message.
#[test]
fn i1439_a_helper_cancel_that_reaches_the_interrupt_branch_names_no_persons_message() {
    for end_first in [true, false] {
        let c = Clock::new();
        let mut m = machine(2);
        m.observe(c.at(0), Obs::Start { n: 1 });
        let ended = Obs::End {
            end: end(1, "aborted", 3, "", None),
            fp: Fp::Same,
        };
        m.cancel_seen(Cancel::Harness);
        if end_first {
            m.observe(c.at(1), ended);
            m.cancel_seen(Cancel::Helpers);
            m.person_interrupted(c.at(2));
        } else {
            m.cancel_seen(Cancel::Helpers);
            m.person_interrupted(c.at(1));
            m.observe(c.at(2), ended);
        }
        assert_eq!(
            m.abort_cause(1).as_deref(),
            Some("the harness cancelled a stalled wait for helper agents"),
            "end first {end_first}"
        );
    }
}

/// The causes a round event names are taken from the machine once each, so a new machine (a fresh session of the loop the harness drives,
/// a rearm) starts with none named and none held back.
#[test]
fn i1439_each_cause_is_taken_once_for_a_round_event_and_a_new_machine_has_its_own() {
    let c = Clock::new();
    let mut m = machine(2);
    round(&mut m, &c, 0, 1, "aborted", None);
    round(&mut m, &c, 1, 2, "aborted", Some("Stream ended"));
    assert_eq!(
        m.take_new_causes(),
        vec![
            (1, "the engine's round record gives no cause".to_string()),
            (2, "the engine's error: \"Stream ended\"".to_string()),
        ]
    );
    assert!(m.take_new_causes().is_empty(), "a cause is named once");
    round(&mut m, &c, 2, 3, "completed", None);
    round(&mut m, &c, 3, 4, "aborted", None);
    assert_eq!(
        m.take_new_causes(),
        vec![(4, "the engine's round record gives no cause".to_string())]
    );
    let mut fresh = machine(2);
    round(&mut fresh, &c, 10, 1, "aborted", None);
    assert_eq!(
        fresh.take_new_causes().len(),
        1,
        "a new machine's first cause is named"
    );
}
