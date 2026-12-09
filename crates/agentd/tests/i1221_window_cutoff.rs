//! Issue 1221: the cutoff of the window of the brake inside a round comes from measured stops.
//!
//! Every goal-loop brake event of both test stages for the 2,506 runs created from 2026-11-17 to 2026-12-08 was read. The window rule made 8
//! stops, all on releases before the share check of issue 1215, and all 8 were new work: no counted call repeated an earlier input; the
//! counted calls were answers seen before, answers with one or two new lines, failed calls and, in one run, calls beyond the allowance of
//! 100. They counted 9.1 to 32.7 percent of their window's calls. Three runs of 2026-11-17 that looped on a poll of `sleep 20; echo N` were
//! ended by the 30 calls in a row; over the whole run 95.3 to 97.6 percent of their calls counted. One half (`WINDOW_SHARE` 2) sits between
//! the two groups. The rows below are those stops as (credited, counted) pairs, spread over the window with text after every tenth call so
//! that only the window can stop them. The recorded reviewer runs of the helper-hold replay, played without the hold, are new work too and go on.
//! Pure: the tests move the clock, the CPU readings and the tree by hand.
#![allow(clippy::unwrap_used)]

use crate::direct_goal_b728::{DONE_TRACE, TRACES, replay, trace};
use crate::i1215_window_share::{Clock, idle_cpu, watch, window_of};
use agentd::direct::goal::machine::Rule;
use agentd::direct::goal::watch::{WINDOW_SHARE, Watch, WireTools, feed_update};
use agentd::engine::tools::TitleStyle;
use harness_protocol::direct::HARNESS_STOP_PREFIX;
use serde_json::json;
use std::time::Instant;

/// The window of `credited` calls of new work and `counted` calls of no progress, looked at after 21 minutes with the CPU idle.
fn look_at_21_minutes(w: &mut Watch, c: &Clock, credited: u64, counted: u64) -> Option<String> {
    let last = window_of(w, c, credited, counted);
    assert!(last < 20 * 60, "{last}");
    idle_cpu(w, c, 0, 21 * 60);
    w.look(c.at(21 * 60), Some("t0".into())).map(|b| {
        assert_eq!(b.rule, Rule::RoundNoProgress);
        b.detail
    })
}

fn goes_on(credited: u64, counted: u64) {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    let got = look_at_21_minutes(&mut w, &c, credited, counted);
    assert_eq!(got, None, "{counted} of {} counted", credited + counted);
}

fn stops(credited: u64, counted: u64) -> String {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    look_at_21_minutes(&mut w, &c, credited, counted).unwrap_or_else(|| {
        panic!(
            "{counted} of {} counted: the window stops",
            credited + counted
        )
    })
}

/// The 8 window stops of the measured runs (issue 1221), as (credited, counted).
const NEW_WORK: [(u64, u64); 8] = [
    // 10 of 110, 9.1 percent: 100 calls credited, then new calls beyond the allowance
    (100, 10),
    // 10 of 75, 13.3 percent: the read-only review of issue 1215
    (65, 10),
    // 11 of 67, 16.4 percent: a test-failure investigation
    (56, 11),
    (48, 10),
    // 13 of 63, 20.6 percent: its follow-up run reported done
    (50, 13),
    // 11 of 46, 23.9 percent: planning a design
    (35, 11),
    // 13 of 51, 25.5 percent: a reading pass of a 15-item brief
    (38, 13),
    // 18 of 55, 32.7 percent: its follow-up run reported done
    (37, 18),
];

#[test]
fn i1221_every_measured_window_stop_of_new_work_goes_on() {
    // TRIGGER PRESENT: 20 minutes with no file changed and at least 10 calls counted in each row; the share of issue 1215 stopped five of them
    let mut stopped = Vec::new();
    for (credited, counted) in NEW_WORK {
        let c = Clock(Instant::now());
        let mut w = watch(&c);
        if let Some(d) = look_at_21_minutes(&mut w, &c, credited, counted) {
            stopped.push(format!("{counted} of {}: {d}", credited + counted));
        }
    }
    assert!(stopped.is_empty(), "{stopped:#?}");
}

#[test]
fn i1221_the_review_of_issue_1215_goes_on() {
    // issue 1215: the read-only review, 10 of 75 counted in 20 minutes
    goes_on(65, 10);
}

#[test]
fn i1221_the_run_of_issue_470_goes_on() {
    goes_on(48, 10);
}

#[test]
fn i1221_the_polling_loops_are_stopped_with_the_words_of_the_window() {
    // issue 1221, runs of 2026-11-17 that looped on `sleep 20; echo N`: 41 of 42, 41 of 43 and 38 of 39 calls counted. The text after every
    // tenth call keeps the 30 calls in a row from firing, so the window must stop them.
    for (credited, counted) in [(1, 41), (2, 41), (1, 38)] {
        let total = credited + counted;
        let d = stops(credited, counted);
        assert_eq!(
            d,
            format!(
                "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and {counted} of {total} tool calls counted as no progress. CPU idle."
            )
        );
    }
}

#[test]
fn i1221_half_of_the_window_calls_is_the_boundary() {
    // 33 of 66 is one half: stopped
    let d = stops(33, 33);
    assert!(
        d.contains("no file changed and 33 of 66 tool calls counted as no progress"),
        "{d}"
    );
    // 33 of 67 is less: the run goes on
    goes_on(34, 33);
}

#[test]
fn i1221_the_recorded_reviewer_runs_without_the_hold_go_on_by_the_share_alone() {
    // The release gate of 2026-11-01: helper reviewers replayed without the hold (23 to 47 percent counted). They are new work; the share
    // alone lets them go on through their recorded end and ten minutes after it.
    for (name, src) in TRACES.into_iter().chain([("ent1", DONE_TRACE)]) {
        let t = trace(src);
        let stop = t["stopAt"].as_u64().unwrap();
        let got = replay(&t, false, Some(WINDOW_SHARE), stop + 600);
        assert_eq!(got, None, "{name}");
    }
}

#[test]
fn i1221_the_builder_gives_the_rules_of_before_for_replays() {
    // `with_window_share(None)` is the rule before issue 1215, under which the 8 stops were made: all 8 stop. `Some(6)` is the share of
    // issue 1215: the five rows from 17.2 percent up stop. The default share stops none of them.
    let stopped_under = |share: Option<u32>| {
        NEW_WORK
            .iter()
            .filter(|(credited, counted)| {
                let c = Clock(Instant::now());
                let mut w = watch(&c).with_window_share(share);
                look_at_21_minutes(&mut w, &c, *credited, *counted).is_some()
            })
            .count()
    };
    assert_eq!(stopped_under(None), 8);
    assert_eq!(stopped_under(Some(6)), 5);
    assert_eq!(stopped_under(Some(WINDOW_SHARE)), 0);
    assert_eq!(WINDOW_SHARE, 2);
}

#[test]
fn i1221_a_share_of_zero_is_read_as_one() {
    // `Some(1)` stops a window only when no call of it was credited: 10 of 10 stops and 10 of 11 goes on. `Some(0)` is read as `Some(1)`, so
    // a share of zero never switches the window off.
    for share in [Some(0), Some(1)] {
        let c = Clock(Instant::now());
        let mut w = watch(&c).with_window_share(share);
        assert!(
            look_at_21_minutes(&mut w, &c, 0, 10).is_some(),
            "{share:?}: 10 of 10"
        );
        let mut w = watch(&c).with_window_share(share);
        assert_eq!(
            look_at_21_minutes(&mut w, &c, 1, 10),
            None,
            "{share:?}: 10 of 11"
        );
    }
}

// ---- the helper hold at the default share -------------------------------------------------------------------------------------------

fn tools(delegate: bool) -> WireTools<'static> {
    WireTools {
        completion: "mark_goal_complete",
        delegate: delegate.then_some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    }
}

/// A read of file `file` on the wire: the call `id` asks for it and its answer has four lines of it (the same lines each time it is read).
fn read(w: &mut Watch, c: &Clock, id: &str, file: u64, at: u64, delegate: bool) {
    feed_update(
        w,
        c.at(at),
        &json!({"sessionUpdate": "tool_call", "toolCallId": id, "kind": "read", "title": "read", "status": "pending", "rawInput": {"file": file}}),
        tools(delegate),
    );
    let lines: Vec<String> = (0..4).map(|l| format!("file {file} line {l}")).collect();
    feed_update(
        w,
        c.at(at),
        &json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": [{"query": "q", "result": lines.join("\n"), "success": true}]}),
        tools(delegate),
    );
}

fn text(w: &mut Watch, c: &Clock, at: u64, delegate: bool) {
    feed_update(
        w,
        c.at(at),
        &json!({"sessionUpdate": "agent_message_chunk", "content": {"text": "words"}}),
        tools(delegate),
    );
}

/// The engine reads 20 files (new work), starts three reviewers at 300 s that each read the same 20 files again (text after every tenth
/// read), and gets their findings at 1,500 s. The CPU is idle; the tree is looked at every 5 seconds from then up to 1,800 s. Returns the
/// stop's words, if any.
fn reviewers_reread(delegate: bool) -> Option<String> {
    let c = Clock(Instant::now());
    let mut w = watch(&c);
    for f in 0..20u64 {
        read(&mut w, &c, &format!("own{f}"), f, 1 + f * 10, delegate);
    }
    text(&mut w, &c, 250, delegate);
    for h in 0..3u64 {
        feed_update(
            &mut w,
            c.at(300 + h),
            &json!({"sessionUpdate": "tool_call", "toolCallId": format!("h{h}"), "kind": "think", "title": "spawn_agent: review", "status": "pending"}),
            tools(delegate),
        );
    }
    let mut n = 0u64;
    for h in 0..3u64 {
        for f in 0..20u64 {
            read(&mut w, &c, &format!("r{h}-{f}"), f, 310 + n * 15, delegate);
            n += 1;
            if n.is_multiple_of(10) {
                text(&mut w, &c, 310 + n * 15, delegate);
            }
        }
    }
    for h in 0..3u64 {
        feed_update(
            &mut w,
            c.at(1500 + h),
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": format!("h{h}"), "status": "completed", "rawOutput": "findings"}),
            tools(delegate),
        );
    }
    idle_cpu(&mut w, &c, 0, 1500);
    for s in (1505..=1800).step_by(5) {
        w.cpu(c.at(s), Some(0));
        if let Some(b) = w.look(c.at(s), Some("t0".into())) {
            assert_eq!(b.rule, Rule::RoundNoProgress);
            return Some(b.detail);
        }
    }
    None
}

#[test]
fn i1221_reviewers_that_reread_the_same_files_are_stopped_without_the_hold_and_not_with_it() {
    // Without the hold the reviewers' reads are the engine's own: inputs it asked before with answers it saw before, all counted, and the
    // three helper calls with them: 63 of 83, more than half.
    let d = reviewers_reread(false)
        .expect("TRIGGER PRESENT: the reviewers' reads counted without the hold");
    assert_eq!(
        d,
        format!(
            "{HARNESS_STOP_PREFIX} Cline made no progress in 20 minutes: no file changed and 63 of 83 tool calls counted as no progress. CPU idle."
        )
    );
    // With the hold the reviewers' time is paused and their calls are not counted: the run goes on.
    assert_eq!(reviewers_reread(true), None);
}
