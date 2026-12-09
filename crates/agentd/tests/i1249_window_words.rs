//! Issue 1249: the words of a window stop count the calls the share rule judged.
//!
//! The window of the brake inside a round stops only when the calls counted as no progress are at least half of the window's calls (issues
//! 1215 and 1221). The window begins at the last changed file, boundary or busy stretch: a stretch the session's CPU counted as progress
//! starts its counts again. The stop's words printed the calls counted against every credit since the last change of the tree, so after a busy
//! stretch that followed credited reads the share they showed could look far smaller than half. The words now print the two numbers of the
//! window, the calls counted and all its calls, so the share a window stop shows is the one it was judged on.
//! Pure: the tests move the clock, the CPU readings and the tree by hand.
#![allow(clippy::unwrap_used)]

use crate::i1215_window_share::{Clock, watch};
use agentd::direct::goal::machine::Rule;
use agentd::direct::goal::watch::{Answer, Watch};
use harness_protocol::direct::HARNESS_STOP_PREFIX;
use std::time::Instant;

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

/// A call that brings fewer than three new lines (a poll that prints one line, the same each time): counted as no progress.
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

/// 60 credited reads, then 30 checks in a row while a build keeps the CPU busy (150 percent of one CPU) up to second 100: the stretch is
/// progress and the window's counts start again at second 100. Returns the watch and the CPU counter, which stays where it is from here (idle).
fn after_a_busy_stretch(c: &Clock) -> (Watch, u64) {
    let mut w = watch(c);
    let mut ticks = 0u64;
    for n in 0..60 {
        new_work(&mut w, c, n, 1 + n);
    }
    for k in 0..30u64 {
        no_progress(&mut w, c, k, 70 + k);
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
    assert_eq!(w.new_credits(), 60, "the 60 reads earned their credit");
    (w, ticks)
}

/// Idle CPU readings and a look every 5 s from second 105 to 21 minutes after the stretch; `call(w, s)` makes the calls of second `s`.
/// Returns the second and the detail of the stop.
fn idle_window(
    w: &mut Watch,
    c: &Clock,
    ticks: u64,
    mut call: impl FnMut(&mut Watch, u64),
) -> (u64, String) {
    for s in (105..=100 + 21 * 60).step_by(5) {
        w.cpu(c.at(s), Some(ticks));
        call(w, s);
        if let Some(b) = w.look(c.at(s), Some("t0".into())) {
            assert_eq!(b.rule, Rule::RoundNoProgress);
            return (s, b.detail);
        }
    }
    panic!("the window is stopped within 21 minutes of the busy stretch");
}

#[test]
fn i1249_the_words_count_the_calls_of_the_window_after_a_busy_stretch() {
    // After the stretch the model polls 10 times over 20 minutes, a line of text after each poll: the rule judges 10 counted of 10 calls,
    // and the words say the same 10 of 10, not 10 of 70 (the 60 credits of before the stretch are no calls of this window).
    let c = Clock(Instant::now());
    let (mut w, ticks) = after_a_busy_stretch(&c);
    let (s, detail) = idle_window(&mut w, &c, ticks, |w, s| {
        if (s - 100) % 120 == 0 && s - 100 <= 20 * 60 {
            no_progress(w, &c, 100 + s, s);
            w.text();
        }
    });
    assert!((100 + 20 * 60..=100 + 21 * 60).contains(&s), "{s}");
    assert_eq!(
        detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 10 of 10 tool calls counted as no progress. CPU idle."
        )
    );
}

#[test]
fn i1249_the_words_count_the_credits_of_the_window_only_after_a_busy_stretch() {
    // After the stretch 20 calls over 20 minutes, one a minute: 8 credited reads (new inputs and lines the run had not seen) and 12 polls,
    // a line of text after each poll. The rule judges 12 counted of 20 (12 times 2 reach 12 plus 8) and stops; the words say 12 of 20, not
    // 12 of 80 (the 60 credits of before the stretch plus the 8 of the window).
    let c = Clock(Instant::now());
    let (mut w, ticks) = after_a_busy_stretch(&c);
    let (s, detail) = idle_window(&mut w, &c, ticks, |w, s| {
        if (s - 100) % 60 != 0 || s - 100 > 20 * 60 {
            return;
        }
        let i = (s - 100) / 60;
        if i % 2 == 1 && i <= 15 {
            new_work(w, &c, 100 + i, s);
        } else {
            no_progress(w, &c, 100 + s, s);
            w.text();
        }
    });
    assert_eq!(w.new_credits(), 68, "the allowance holds all 68 credits");
    assert!((100 + 20 * 60..=100 + 21 * 60).contains(&s), "{s}");
    assert_eq!(
        detail,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 12 of 20 tool calls counted as no progress. CPU idle."
        )
    );
}
