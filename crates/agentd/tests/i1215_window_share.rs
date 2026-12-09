//! Issue 1215: the window of the brake inside a round counts a share of its calls, not a count alone.
//!
//! A read-only review (stage 5.54) read a copy of a repository and ran the project's commands on scratch copies outside the tree for 55 minutes,
//! to write its findings at the end. The harness ended it: "Cline made no progress in 20 minutes: only the records changed and 10 of 75 tool calls
//! counted as no progress" (CPU idle). 65 of the window's calls had brought something new; the window stopped because 10 calls reached the
//! least number of calls (`min_calls`, 10), however many of the others were new work. The window now stops only when the calls counted as no
//! progress are at least a share of the window's calls (`WINDOW_SHARE`). Issue 1221 set the share to one half from the measured stops (new work
//! up to 32.7 percent counted, polling loops 95 percent and up; `i1221_window_cutoff.rs`): the issue's 10 of 75 (13 percent) and the reviewer
//! window of 12 of 62 (19 percent) go on. A window at the share or above stops with the words of before.
//! Pure: the tests move the clock, the CPU readings and the tree by hand.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::machine::Rule;
use agentd::direct::goal::watch::{Answer, WINDOW_SHARE, Watch, WatchLimits};
use harness_protocol::direct::{DirectOutcome, HARNESS_STOP_PREFIX};
use std::time::{Duration, Instant};

fn limits() -> WatchLimits {
    WatchLimits {
        calls: 30,
        window: Duration::from_secs(20 * 60),
        min_calls: 10,
        who: "Cline",
    }
}

pub(crate) struct Clock(pub(crate) Instant);

impl Clock {
    pub(crate) fn at(&self, s: u64) -> Instant {
        self.0 + Duration::from_secs(s)
    }
}

/// The watch of a run with the stage defaults: the allowance of 100 calls that bring something new, and the CPU signal on at 50 percent.
pub(crate) fn watch(c: &Clock) -> Watch {
    Watch::new(limits(), c.at(0), Some("t0".into()))
        .with_new_calls(100)
        .with_busy_pct(50)
}

/// A reading of an idle session every 5 s from `from_s` to `to_s`: the stop says "CPU idle." as the issue's did.
pub(crate) fn idle_cpu(w: &mut Watch, c: &Clock, from_s: u64, to_s: u64) {
    for s in (from_s..=to_s).step_by(5) {
        w.cpu(c.at(s), Some(0));
    }
}

/// A call that reads something the run had not seen: a new input and four new lines. Number `n` of the run.
fn new_work(w: &mut Watch, c: &Clock, n: u64, at_s: u64) {
    let id = format!("new{n}");
    w.tool_call_keyed(c.at(at_s), &id, 1000 + n);
    w.tool_done(
        &id,
        Some(&Answer {
            lines: vec![n * 10 + 1, n * 10 + 2, n * 10 + 3, n * 10 + 4],
            ok: true,
        }),
    );
}

/// A call that brings fewer than three new lines (a check of a scratch copy that prints one line, the same each time): counted as no progress.
fn no_progress(w: &mut Watch, c: &Clock, n: u64, at_s: u64) {
    let id = format!("old{n}");
    w.tool_call_keyed(c.at(at_s), &id, 5000 + n);
    w.tool_done(
        &id,
        Some(&Answer {
            lines: vec![7],
            ok: true,
        }),
    );
}

/// `credited` calls of new work and `counted` calls of no progress spread over the window (the no-progress calls among the others), with
/// the model's text after every tenth call, as a review that reads, checks and says what it found does. Returns the second of the last call.
pub(crate) fn window_of(w: &mut Watch, c: &Clock, credited: u64, counted: u64) -> u64 {
    let total = credited + counted;
    let step = (20 * 60 - 30) / total;
    let (mut n_new, mut n_old) = (0u64, 0u64);
    let mut at = 1;
    for i in 0..total {
        at = 1 + i * step;
        // the no-progress calls are spread evenly among the others
        if n_old < counted && n_old * total <= i * counted {
            no_progress(w, c, n_old, at);
            n_old += 1;
        } else if n_new < credited {
            new_work(w, c, n_new, at);
            n_new += 1;
        } else {
            no_progress(w, c, n_old, at);
            n_old += 1;
        }
        if i % 10 == 9 {
            w.text();
        }
    }
    assert_eq!((n_new, n_old), (credited, counted));
    at
}

#[test]
fn i1215_a_window_of_mostly_new_work_is_not_stopped() {
    // The issue's run: 20 minutes, no file changed, 65 calls that brought something new and 10 that did not, the CPU idle.
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    let last = window_of(&mut w, &c, 65, 10);
    assert!(last < 20 * 60, "{last}");
    idle_cpu(&mut w, &c, 0, 21 * 60);
    assert_eq!(w.new_credits(), 65, "the 65 reads earned their credit");
    // TRIGGER PRESENT: 20 minutes with no file changed and 10 calls counted, the least number of calls of the window (the old rule stopped here)
    assert!(w.calls_in_a_row() < 30, "{}", w.calls_in_a_row());
    assert_eq!(w.look(c.at(21 * 60), Some("t0".into())), None);
    // and the run goes on reading after the window
    new_work(&mut w, &c, 100, 21 * 60 + 1);
    idle_cpu(&mut w, &c, 21 * 60, 25 * 60);
    assert_eq!(w.look(c.at(25 * 60), Some("t0".into())), None);
}

#[test]
fn i1215_a_window_of_mostly_no_progress_is_stopped_with_the_words_of_before() {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    window_of(&mut w, &c, 10, 20);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    let b = w
        .look(c.at(21 * 60), Some("t0".into()))
        .expect("20 of 30 calls counted as no progress");
    assert_eq!(b.rule, Rule::RoundNoProgress);
    assert_eq!(
        b.detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 20 of 30 tool calls counted as no progress. CPU idle."
        )
    );
    assert_eq!(
        DirectOutcome::StoppedOther.label_for(Some(&b.detail)),
        "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes: no file changed and 20 of 30 tool calls counted as no progress)"
    );
}

#[test]
fn i1215_a_window_whose_calls_are_half_no_progress_is_stopped() {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    window_of(&mut w, &c, 15, 15);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    let b = w
        .look(c.at(21 * 60), Some("t0".into()))
        .expect("15 of 30 calls counted as no progress");
    assert!(
        b.detail
            .contains("no file changed and 15 of 30 tool calls counted as no progress"),
        "{}",
        b.detail
    );
}

#[test]
fn i1215_a_loop_of_checks_after_the_new_work_is_still_stopped() {
    // After the issue's window the model only checks (one line, the same each time) and writes a line of text between the checks, so 30 in a
    // row is never reached: the window stops once the checks are half of its calls.
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    window_of(&mut w, &c, 65, 10);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    assert_eq!(w.look(c.at(21 * 60), Some("t0".into())), None);
    let mut stopped = None;
    for k in 0..200u64 {
        let at = 21 * 60 + 1 + k * 10;
        no_progress(&mut w, &c, 100 + k, at);
        w.text();
        idle_cpu(&mut w, &c, at, at + 9);
        if let Some(b) = w.look(c.at(at + 9), Some("t0".into())) {
            stopped = Some((k, b));
            break;
        }
    }
    let (k, b) = stopped.expect("the checks are stopped");
    // 10 checks in the window and 55 after it (k counts from 0): 65 of 130 is half, the checks have caught up with the 65 credits
    assert_eq!(k, 54, "{}", b.detail);
    assert_eq!(
        b.detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 65 of 130 tool calls counted as no progress. CPU idle."
        )
    );
}

#[test]
fn i1215_the_share_is_one_half_of_the_window_calls() {
    assert_eq!(WINDOW_SHARE, 2);
    // 11 of 22 is one half: stopped
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    window_of(&mut w, &c, 11, 11);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    let b = w
        .look(c.at(21 * 60), Some("t0".into()))
        .expect("11 of 22 calls counted as no progress");
    assert!(
        b.detail
            .contains("no file changed and 11 of 22 tool calls counted as no progress"),
        "{}",
        b.detail
    );
    // 11 of 23 is less: the run goes on
    let mut w = watch(&c);
    window_of(&mut w, &c, 12, 11);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    assert_eq!(w.look(c.at(21 * 60), Some("t0".into())), None);
}

#[test]
fn i1215_the_reviewer_window_of_the_live_stop_of_b728_goes_on() {
    // The words of the live run that the judges of the live rows read: 12 of 62 (19 percent). Those calls were reviewer work, new
    // work, recorded before the helper hold existed; below one half the window goes on (issue 1221).
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    window_of(&mut w, &c, 50, 12);
    idle_cpu(&mut w, &c, 0, 21 * 60);
    assert_eq!(w.look(c.at(21 * 60), Some("t0".into())), None);
}

#[test]
fn i1215_the_share_counts_only_the_calls_of_the_window_after_a_busy_stretch() {
    // 60 calls of new work, then 30 checks in a row while a build keeps the CPU busy: the stretch is progress and the counts start again
    // (`forgive`). Then the CPU is idle and the model polls 10 times over 20 minutes, a line of text after each poll. The credits of before the
    // busy stretch are not calls of this window for the share: 10 of 10 is no progress, and the run is stopped as it was before issue 1215, with
    // the words of before (they count every credit since the last change of the tree).
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    let mut ticks = 0u64;
    for n in 0..60 {
        new_work(&mut w, &c, n, 1 + n);
    }
    for k in 0..30u64 {
        no_progress(&mut w, &c, k, 70 + k);
    }
    for s in (0..=100).step_by(5) {
        ticks += 150 * 5;
        w.cpu(c.at(s), Some(ticks));
    }
    assert_eq!(
        w.look(c.at(100), Some("t0".into())),
        None,
        "the busy stretch is progress"
    );
    assert_eq!(w.calls_in_a_row(), 0);
    let mut stopped = None;
    for s in (105..=100 + 21 * 60).step_by(5) {
        w.cpu(c.at(s), Some(ticks));
        if (s - 100) % 120 == 0 && s - 100 <= 20 * 60 {
            no_progress(&mut w, &c, 100 + s, s);
            w.text();
        }
        if let Some(b) = w.look(c.at(s), Some("t0".into())) {
            stopped = Some((s, b));
            break;
        }
    }
    let (s, b) = stopped.expect("10 polls of an idle session over the window are stopped");
    assert!((100 + 20 * 60..=100 + 21 * 60).contains(&s), "{s}");
    assert_eq!(
        b.detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 10 of 70 tool calls counted as no progress. CPU idle."
        )
    );
}

#[test]
fn i1215_the_credits_of_before_a_changed_file_are_not_calls_of_the_next_window() {
    // 60 calls of new work, then a changed file; then 10 polls over 20 minutes with a line of text after each: 10 of 10, stopped.
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    for n in 0..60 {
        new_work(&mut w, &c, n, 1 + n);
    }
    assert_eq!(
        w.look(c.at(70), Some("t1".into())),
        None,
        "the tree changed"
    );
    for k in 0..10u64 {
        no_progress(&mut w, &c, k, 80 + k * 120);
        w.text();
    }
    idle_cpu(&mut w, &c, 0, 70 + 21 * 60);
    let b = w
        .look(c.at(70 + 21 * 60), Some("t1".into()))
        .expect("10 polls over the window after the change");
    assert_eq!(
        b.detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 10 of 10 tool calls counted as no progress. CPU idle."
        )
    );
}
