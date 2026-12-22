//! Issue 686: the words of the no-progress brake say only what the harness measured. The stop after helper agent calls stayed open past the
//! harness's cancels counts the cancels across the run and looks at no tree for that sentence, so its first sentence makes no claim about
//! the files. The card's number of tool calls counts the `tool_call` records of the Cline wire and not their `tool_call_update` records:
//! a stretch of 5 calls, which the wire carries as 10 records, is 5 calls on the stop.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::watch::{Watch, WatchLimits, WireTools, feed_update};
use agentd::engine::tools::TitleStyle;
use harness_protocol::direct::{DirectOutcome, HARNESS_STOP_PREFIX};
use serde_json::json;
use std::time::{Duration, Instant};

const GAVE_UP: &str = "Cline made no progress: helper agent calls stayed open after the harness cancelled them 2 times";

/// Limits under which 5 calls reach the least number of calls of the 20-minute window.
fn limits() -> WatchLimits {
    WatchLimits {
        calls: 30,
        window: Duration::from_secs(20 * 60),
        min_calls: 5,
        who: "Cline",
    }
}

/// The tools of the Cline wire, as the goal module builds them.
fn cline_tools() -> WireTools<'static> {
    WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    }
}

#[test]
fn i686_the_helper_give_up_stop_claims_nothing_about_the_files() {
    let w = Watch::new(limits(), Instant::now(), Some("t0".into()));
    let b = w.helper_gave_up(2);
    let first = b
        .detail
        .strip_prefix(HARNESS_STOP_PREFIX)
        .unwrap()
        .trim_start()
        .split(". ")
        .next()
        .unwrap()
        .trim_end_matches('.');
    assert_eq!(first, GAVE_UP, "{}", b.detail);
    assert!(!b.detail.contains("no file changed"), "{}", b.detail);
}

#[test]
fn i686_the_label_of_the_helper_give_up_stop_names_the_cancels_alone() {
    let w = Watch::new(limits(), Instant::now(), Some("t0".into()));
    let b = w.helper_gave_up(2);
    assert_eq!(
        DirectOutcome::StoppedOther.label_for(Some(&b.detail)),
        format!("Cline stopped: the harness ended the run ({GAVE_UP})")
    );
}

#[test]
fn i686_five_calls_with_their_five_updates_are_five_calls_on_the_stop() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    // The allowance of credits is on, as in a run: the same input and one answer line each time earn none, not even the first.
    let mut w = Watch::new(limits(), at(0), Some("t0".into())).with_new_calls(100);
    let mut records = 0;
    for i in 0..5u64 {
        let id = format!("call-{i}");
        feed_update(
            &mut w,
            at(10 + i * 60),
            &json!({"sessionUpdate": "tool_call", "toolCallId": id, "kind": "execute", "title": "run_commands: make check",
                "status": "pending", "rawInput": {"commands": ["make check"]}}),
            cline_tools(),
        );
        feed_update(
            &mut w,
            at(20 + i * 60),
            &json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
                "rawOutput": [{"query": "make check", "result": "waiting", "success": true}]}),
            cline_tools(),
        );
        records += 2;
    }
    assert_eq!(records, 10);
    assert_eq!(w.calls_in_a_row(), 5);
    assert_eq!(w.new_credits(), 0);
    // past the window, with the tree as it was
    let b = w
        .look(at(20 * 60 + 30), Some("t0".into()))
        .expect("the window stops the run");
    assert!(
        b.detail
            .contains("5 of 5 tool calls counted as no progress"),
        "{}",
        b.detail
    );
}
