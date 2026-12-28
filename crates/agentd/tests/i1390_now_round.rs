//! Issue 1390: a round that a person's `ham say --now` message ended, and the continues before it, count toward no brake of the goal
//! loop. The message module's interrupt ends the engine's turn (`TurnEnd.interrupted`, answered last by the goal module); the module then
//! tells the machine (`Machine::person_interrupted`), and its no-change counts (`kicks`, `idle`, `text_only` and the pending continue)
//! start again. The round the interrupt ended may reach the machine from the rounds log before or after that turn end: the result is the
//! same either way. Without the interrupt the same rounds still brake. Issue 1528: the count of the same `BLOCKED:` line starts again too.
//! Pure: no file, no engine, the tests move time by hand.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::machine::{Brake, Cancel, Decision, Fp, Limits, Machine, Obs, Rule};
use agentd::direct::goal::rounds::RoundEnd;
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

/// A machine whose loop began on a known tree, so a round that ends on [`Fp::Same`] changed no file.
fn machine() -> Machine {
    Machine::new(Limits::default()).with_base(Some("t0".to_string()))
}

/// A round that ran: start, then end with no change of the tree.
fn round(m: &mut Machine, c: &Clock, s: u64, n: u64, status: &str, iterations: u32) {
    m.observe(c.at(s), Obs::Start { n });
    m.observe(
        c.at(s),
        Obs::End {
            end: end(n, status, iterations, "I looked at the parser."),
            fp: Fp::Same,
        },
    );
}

fn brake(d: Decision) -> Brake {
    match d {
        Decision::Brake(b) => b,
        other => panic!("expected a brake, got {other:?}"),
    }
}

fn no_brake(d: &Decision, what: &str) {
    assert!(
        matches!(d, Decision::Kick | Decision::Wait),
        "TRIGGER PRESENT: {what}: the round a ham say --now message ended counted toward a brake: {d:?}"
    );
}

/// Where the interrupt falls against the end of the round it ended.
#[derive(Clone, Copy, Debug)]
enum Order {
    /// The rounds log shows the round's end first, then the turn end of the interrupt reaches the module.
    EndFirst,
    /// The turn end of the interrupt reaches the module while the round is still open; its end line is read after.
    InterruptFirst,
}

const ORDERS: [Order; 2] = [Order::EndFirst, Order::InterruptFirst];

/// Round `n` starts at `s` and is cancelled: it ends with `status` and changed no file. With `person` the cancel is a person's `--now`
/// message and the module tells the machine.
fn interrupted_round(
    m: &mut Machine,
    c: &Clock,
    s: u64,
    n: u64,
    status: &str,
    order: Order,
    person: bool,
) {
    m.observe(c.at(s), Obs::Start { n });
    let ended = Obs::End {
        end: end(n, status, 3, "I was looking at the parser."),
        fp: Fp::Same,
    };
    match order {
        Order::EndFirst => {
            m.observe(c.at(s + 1), ended);
            if person {
                m.person_interrupted(c.at(s + 2));
            }
        }
        Order::InterruptFirst => {
            if person {
                m.person_interrupted(c.at(s + 1));
            }
            m.observe(c.at(s + 2), ended);
        }
    }
}

/// A completed round with no change, a continue, the continue's round that the `--now` message ended `status`, then a completed round with
/// no change (the round that answers the message) and one continue: the decision 15 s after that continue.
fn continue_now_continue(order: Order, person: bool, status: &str) -> Decision {
    let c = Clock::new();
    let mut m = machine();
    round(&mut m, &c, 0, 1, "completed", 4);
    assert_eq!(m.decide(c.at(15)), Decision::Kick, "the first continue");
    m.kicked(c.at(15));
    interrupted_round(&mut m, &c, 16, 2, status, order, person);
    round(&mut m, &c, 21, 3, "completed", 4);
    assert_eq!(
        m.decide(c.at(40)),
        Decision::Kick,
        "a continue after the message's round"
    );
    m.kicked(c.at(40));
    m.decide(c.at(55))
}

#[test]
fn i1390_continue_now_interrupt_continue_with_no_change_is_no_brake_in_both_orders() {
    for order in ORDERS {
        let d = continue_now_continue(order, true, "aborted");
        no_brake(&d, &format!("{order:?}"));
        assert_eq!(d, Decision::Kick, "{order:?}: the loop is asked again");
    }
}

#[test]
fn i1390_an_interrupted_round_that_ended_completed_counts_toward_no_brake_in_both_orders() {
    // The engine finished its round just as the message's cancel came, so the round's end word is `completed`. Whichever the module
    // learns first, the round counts toward no brake.
    for order in ORDERS {
        let d = continue_now_continue(order, true, "completed");
        no_brake(&d, &format!("{order:?}"));
        assert_eq!(d, Decision::Kick, "{order:?}");
    }
}

#[test]
fn i1390_without_the_interrupt_the_same_rounds_get_the_checks_of_the_goal_card() {
    // Issue 1439: the dead-loop rule ends no run while the goal is open. Without the interrupt the same rounds still count: the round
    // the cancel ended is followed by a completed round with no change, so both continues count and the loop gets the checks of the goal
    // card, where the person's interrupt gives a plain continue.
    for order in ORDERS {
        let d = continue_now_continue(order, false, "aborted");
        assert_eq!(d, Decision::Checks, "{order:?}: the rule holds");
        assert_ne!(
            continue_now_continue(order, true, "aborted"),
            Decision::Checks,
            "{order:?}: with the interrupt the same rounds get a plain continue"
        );
    }
}

/// `before` completed rounds with no change and `iterations` model calls, the round a cancel ended `status` (a person's `--now` with
/// `person`), then `after` more such rounds. Returns the machine, its clock and the second of the last round.
fn rounds_around_interrupt(
    order: Order,
    person: bool,
    status: &str,
    iterations: u32,
    before: u64,
    after: u64,
) -> (Machine, Clock, u64) {
    let c = Clock::new();
    let mut m = machine();
    let mut s = 0;
    for n in 1..=before {
        s += 1;
        round(&mut m, &c, s, n, "completed", iterations);
        no_brake(&m.decide(c.at(s)), "before the interrupt");
    }
    s += 1;
    interrupted_round(&mut m, &c, s, before + 1, status, order, person);
    s += 2;
    for n in before + 2..before + 2 + after {
        s += 1;
        round(&mut m, &c, s, n, "completed", iterations);
    }
    (m, c, s)
}

#[test]
fn i1390_rounds_with_no_change_start_again_after_the_interrupt() {
    for (order, status) in ORDERS
        .into_iter()
        .flat_map(|o| [(o, "aborted"), (o, "completed")])
    {
        let what = format!("{order:?}, the interrupted round ended {status}");
        // Four rounds before and four after: nine with the interrupted one, but no five in a row since the person's message.
        let (mut m, c, s) = rounds_around_interrupt(order, true, status, 4, 4, 4);
        no_brake(&m.decide(c.at(s)), &format!("{what}: 4 rounds after"));
        // The fifth round after the interrupt brakes: the rule holds.
        round(&mut m, &c, s + 1, 99, "completed", 4);
        assert_eq!(
            brake(m.decide(c.at(s + 1))).rule,
            Rule::NoProgress,
            "{what}"
        );
        // Without the interrupt the same rounds brake.
        let (mut m, c, s) = rounds_around_interrupt(order, false, status, 4, 4, 4);
        assert_eq!(brake(m.decide(c.at(s))).rule, Rule::NoProgress, "{what}");
    }
}

#[test]
fn i1390_text_only_rounds_start_again_after_the_interrupt() {
    for order in ORDERS {
        let (mut m, c, s) = rounds_around_interrupt(order, true, "aborted", 1, 2, 2);
        no_brake(&m.decide(c.at(s)), &format!("{order:?}: 2 rounds after"));
        round(&mut m, &c, s + 1, 99, "completed", 1);
        assert_eq!(
            brake(m.decide(c.at(s + 1))).rule,
            Rule::TextOnly,
            "{order:?}: three text-only rounds after the interrupt"
        );
        let (mut m, c, s) = rounds_around_interrupt(order, false, "aborted", 1, 2, 2);
        assert_eq!(brake(m.decide(c.at(s))).rule, Rule::TextOnly, "{order:?}");
    }
}

#[test]
fn i1528_a_now_message_clears_the_blocked_count_and_the_rule_counts_from_there() {
    // Issue 1528 changed this rule on purpose: until then the same `BLOCKED:` line before and after the person's message ended the run, so
    // the run stopped on the answer to the person's own words. Now the engine gets a round to act on them.
    let blocked = |n| Obs::End {
        end: end(n, "completed", 4, "BLOCKED: the registry cannot be reached"),
        fp: Fp::Same,
    };
    for order in ORDERS {
        let c = Clock::new();
        let mut m = machine();
        m.observe(c.at(0), Obs::Start { n: 1 });
        m.observe(c.at(0), blocked(1));
        m.observe(c.at(1), Obs::Start { n: 2 });
        match order {
            Order::EndFirst => {
                m.observe(c.at(2), blocked(2));
                m.person_interrupted(c.at(3));
            }
            Order::InterruptFirst => {
                m.person_interrupted(c.at(2));
                m.observe(c.at(3), blocked(2));
            }
        }
        no_brake(&m.decide(c.at(4)), &format!("{order:?}: the message"));
        // The rule holds after it: the same line in the rounds that follow ends the run.
        for n in 3..5 {
            m.observe(c.at(n), Obs::Start { n });
            m.observe(c.at(n), blocked(n));
        }
        assert_eq!(brake(m.decide(c.at(5))).rule, Rule::Blocked, "{order:?}");
    }
}

#[test]
fn i1528_the_modules_own_cancel_of_a_wait_for_helpers_leaves_the_blocked_count() {
    // No person wrote: that turn end reaches `person_interrupted` too when the engine is not told, and it clears nothing.
    let c = Clock::new();
    let mut m = machine();
    for n in 1..3 {
        m.observe(c.at(n), Obs::Start { n });
        if n == 2 {
            m.cancel_seen(Cancel::Helpers);
            m.person_interrupted(c.at(n));
        }
        m.observe(
            c.at(n),
            Obs::End {
                end: end(n, "completed", 4, "BLOCKED: the registry cannot be reached"),
                fp: Fp::Same,
            },
        );
    }
    assert_eq!(brake(m.decide(c.at(3))).rule, Rule::Blocked);
}

// ---- the module's call: the turn end of an interrupt reaches the machine ----------------------------------------------------------

/// The goal module of Cline's loop with the repository's plugin folder; no run is started, so no file, no engine and no process.
fn goal_module() -> std::sync::Arc<agentd::direct::goal::GoalHook> {
    let m: std::collections::BTreeMap<String, String> = [(
        "AGENTD_GOAL_PLUGIN_DIR".to_string(),
        crate::common::plugin_folder().display().to_string(),
    )]
    .into_iter()
    .collect();
    let settings =
        agentd::direct::goal::settings::GoalSettings::from_lookup(&|k| m.get(k).cloned());
    agentd::direct::goal::GoalHook::for_engine("cline", settings).expect("the plugin folder")
}

/// The loop's own continue, as the driver tells the module of it (the module's prompt by its origin and its words).
fn continue_sent(goal: &agentd::direct::goal::GoalHook, no: u32) {
    use agentd::direct::hooks::{DirectHook as _, Event, PromptSent};
    let text = agentd::direct::goal::kick_prompt(true);
    goal.on_event(&Event::PromptSent(PromptSent {
        no,
        session_id: "s1",
        text: &text,
        origin: Some("goal"),
    }));
}

/// A turn end of a prompt that a module's interrupt (`interrupted`) or the engine itself ended.
async fn turn_end(goal: &agentd::direct::goal::GoalHook, interrupted: bool) {
    use agentd::acp::Watched;
    use agentd::direct::classify::{PromptDone, RawEnd, classify};
    use agentd::direct::hooks::{DirectHook as _, TurnEnd, TurnVote};
    let raw = RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: if interrupted { "cancelled" } else { "end_turn" }.into(),
            usage: None,
        })),
        cancel_sent: interrupted,
        message: "I was looking at the parser.".into(),
        setup_error: None,
    };
    let classified = classify(&raw);
    let end = TurnEnd {
        n: 1,
        session_id: Some("s1"),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(0),
        interrupted,
        engine_working: false,
        time_left: Duration::from_secs(600),
        tool_calls: 3,
    };
    assert_eq!(goal.on_turn_end(&end).await, TurnVote::Done);
}

#[tokio::test]
async fn i1390_the_goal_module_tells_its_machine_of_a_now_interrupt_at_the_turn_end() {
    let goal = goal_module();
    continue_sent(&goal, 2);
    continue_sent(&goal, 3);
    assert_eq!(
        goal.continues_without_change(),
        2,
        "the loop's continues count"
    );
    turn_end(&goal, true).await;
    assert_eq!(
        goal.continues_without_change(),
        0,
        "TRIGGER PRESENT: the turn end of a ham say --now interrupt left the continues before it counting toward dead-loop"
    );
}

#[tokio::test]
async fn i1390_a_turn_end_with_no_interrupt_keeps_the_count_of_continues() {
    let goal = goal_module();
    continue_sent(&goal, 2);
    continue_sent(&goal, 3);
    turn_end(&goal, false).await;
    assert_eq!(goal.continues_without_change(), 2);
}
