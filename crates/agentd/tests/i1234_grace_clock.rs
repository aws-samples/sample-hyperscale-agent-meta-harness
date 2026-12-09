//! Issue 1234: the clock of the command grace. A run made its last code change, ran CI for 55 minutes, wrote a records-only commit (the
//! progress check leaves `.ham/lifecycle` out, issue 1139) and started the final CI on that commit. The grace counted from the last code change,
//! so at minute 120 the harness ended the run with the final CI at 91 percent, and the run was delivered without its result.
//!
//! The grace now counts from the later of the last change of the tree and the start of the newest command the run waited for since that change;
//! a hard cap of twice the grace, counted from the last change of the tree, ends the run whatever commands start, so a loop of commands that
//! keep failing is still ended. Pure: the tests move time, the tree and the evidence by hand.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::machine::Rule;
use agentd::direct::goal::watch::{Command, GraceWords, StopKind, Watch, WatchLimits};
use harness_protocol::direct::DirectOutcome;
use std::time::{Duration, Instant};

const MIN: u64 = 60;
const TICK: u64 = 5;

fn limits() -> WatchLimits {
    WatchLimits {
        calls: 30,
        window: Duration::from_secs(20 * MIN),
        min_calls: 10,
        who: "Cline",
    }
}

struct Clock(Instant);

impl Clock {
    fn at(&self, s: u64) -> Instant {
        self.0 + Duration::from_secs(s)
    }
}

/// The default grace: two hours.
fn watch(c: &Clock) -> Watch {
    Watch::new(limits(), c.at(0), Some("t0".into()))
        .with_command_grace(Duration::from_secs(120 * MIN))
}

/// The evidence of a command that started at `start_s` and is still using the CPU at `t`.
fn started_at(start_s: u64, t: u64) -> Command {
    Command::Active {
        age: Duration::from_secs(t.saturating_sub(start_s)),
    }
}

/// What the module does every tick from `from_s` to `to_s`: a poll every ten minutes (a `sleep 595` and a `tail` of the log), the evidence of
/// the tick, then a look at the tree when the watch asks for one. `tree(t)` is the fingerprint at `t`, `evidence(t)` the sample. Returns the
/// second of the first brake and the brake.
fn drive(
    w: &mut Watch,
    c: &Clock,
    from_s: u64,
    to_s: u64,
    tree: impl Fn(u64) -> &'static str,
    evidence: impl Fn(u64) -> Command,
) -> Option<(u64, agentd::direct::goal::machine::Brake)> {
    let mut t = from_s;
    while t <= to_s {
        if t % (10 * MIN) == 30 {
            w.tool_call(c.at(t));
        }
        w.command(c.at(t), evidence(t));
        if w.wants_look(c.at(t), Duration::from_secs(TICK))
            && let Some(b) = w.look(c.at(t), Some(tree(t).into()))
        {
            return Some((t, b));
        }
        t += TICK;
    }
    None
}

#[test]
fn i1234_a_final_check_started_after_a_records_only_commit_is_not_stopped_at_minute_120() {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    // Minute 0: the last code change. The first CI runs from minute 1 to minute 55; at minute 55 the records-only commit (the fingerprint
    // does not see it: the tree stays "t1") and the final CI starts on it and keeps the CPU busy.
    let tree = |_t: u64| "t1";
    let evidence = |t: u64| {
        if t < 55 * MIN {
            started_at(MIN, t)
        } else {
            started_at(55 * MIN, t)
        }
    };
    assert_eq!(w.look(c.at(0), Some("t1".into())), None, "the code change");
    let early = drive(&mut w, &c, TICK, 120 * MIN + 10 * MIN, tree, evidence);
    assert!(
        early.is_none(),
        "the final CI that started at minute 55 was stopped at {:?} s",
        early.map(|(t, b)| (t, b.detail))
    );
    // The grace counts from the start of the final CI: it ends the run two hours after minute 55, not later.
    let (at, b) = drive(&mut w, &c, 130 * MIN + TICK, 300 * MIN, tree, evidence)
        .expect("a check that never ends is still stopped");
    assert!(
        (175 * MIN..175 * MIN + 10 * TICK).contains(&at),
        "ended at {at} s"
    );
    assert_eq!(b.rule, Rule::RoundNoProgress);
    assert_eq!(
        DirectOutcome::StoppedOther.label_for(Some(&b.detail)),
        "Cline stopped: the harness ended the run (Cline made no progress in 2 hours: a command was running, but no file changed)"
    );
}

#[test]
fn i1234_a_new_command_every_50_minutes_cannot_hold_the_run_past_the_hard_cap() {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    // No change of the tree after minute 0; a new command (the same failing suite again) starts every 50 minutes.
    let tree = |_t: u64| "t0";
    let evidence = |t: u64| started_at(t / (50 * MIN) * (50 * MIN) + MIN, t.max(MIN));
    let early = drive(&mut w, &c, TICK, 120 * MIN + 10 * MIN, tree, evidence);
    assert!(
        early.is_none(),
        "the command that started at minute 101 was stopped at {:?}",
        early.map(|(t, b)| (t, b.detail))
    );
    // The hard cap is twice the grace, counted from the last change of the tree: four hours, whatever commands started since.
    let (at, b) = drive(&mut w, &c, 130 * MIN + TICK, 600 * MIN, tree, evidence)
        .expect("the hard cap ends the run");
    assert!(
        (240 * MIN..240 * MIN + 10 * TICK).contains(&at),
        "ended at {at} s"
    );
    assert_eq!(b.rule, Rule::RoundNoProgress);
    assert!(
        b.detail
            .contains("made no progress in 4 hours: a command was running, but no file changed"),
        "{}",
        b.detail
    );
}

#[test]
fn i1234_a_changed_file_starts_the_hard_cap_again() {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    let evidence = |t: u64| started_at(t / (50 * MIN) * (50 * MIN) + MIN, t.max(MIN));
    // The tree changes at minute 100: the cap of four hours counts from there.
    let tree = |t: u64| if t < 100 * MIN { "t0" } else { "t1" };
    let (at, _) =
        drive(&mut w, &c, TICK, 600 * MIN, tree, evidence).expect("the hard cap ends the run");
    assert!(
        (340 * MIN..340 * MIN + 10 * TICK).contains(&at),
        "ended at {at} s"
    );
}

#[test]
fn i1234_the_stop_of_the_cap_names_the_cap_the_controls_and_the_unfinished_command() {
    let c = Clock(Instant::now());
    let mut w = watch(&c).with_grace_words(GraceWords::client());
    let evidence = |t: u64| started_at(t / (50 * MIN) * (50 * MIN) + MIN, t.max(MIN));
    let (at, b) = drive(&mut w, &c, TICK, 600 * MIN, |_t| "t0", evidence).expect("the cap");
    assert!(
        (240 * MIN..240 * MIN + 10 * TICK).contains(&at),
        "ended at {at} s"
    );
    assert!(b.detail.starts_with(
        "The harness ended the run: Cline made no progress in 4 hours: a command was running, but no file changed. "
    ), "{}", b.detail);
    for want in [
        "did not finish",
        "the hard cap of 4 hours",
        "run.command_grace_minutes",
        "--command-grace-minutes",
    ] {
        assert!(b.detail.contains(want), "{want:?} in: {}", b.detail);
    }
    assert_eq!(w.fired(), Some(StopKind::Grace { unfinished: true }));
}
