//! Issue 1290: since Cline fork patch 0021 the answer of a `session/prompt` and the live session figure hold the model calls of the agents Cline
//! starts with `spawn_agent`. The observer writes an end line for each of those agents too, with that agent's own calls, and the goal module
//! adds what the runs spent outside every answered prompt. These tests hold that each model call counts once in what a run used, whichever way
//! its agent ended: inside the answered prompt, after the answer, with a cancelled prompt, or in a round of the engine's own.
//!
//! The traces `b791_traces/cline-3.0.71-0022-subagent-usage.jsonl` and `...-0022-subagent-error-usage.jsonl` hold the session figures of the
//! maintainers' probe of the 22-patch build, byte for byte, after a first line that names the build: one `spawn_agent` whose agent makes two
//! calls, and one whose agent fails at its second call (issue 1505: the prompt is answered all the same).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::acp::{AcpHandler, read_session_usage, read_usage};
use agentd::direct::Deps;
use agentd::direct::collector::DirectCollector;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::rounds::{RoundsReader, read_to_end};
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::usage::{OutsideUsage, now_ms};
use agentd::direct::hooks::{DirectHook, Event, Hooks, Wire};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts};
use harness_protocol::common::Usage;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const fn usage(input: u64, output: u64, read: u64, write: u64) -> Usage {
    Usage {
        input_tokens: input,
        output_tokens: output,
        cache_read_input_tokens: read,
        cache_write_input_tokens: write,
    }
}

fn sum(parts: &[Usage]) -> Usage {
    parts.iter().fold(Usage::default(), |a, u| Usage {
        input_tokens: a.input_tokens + u.input_tokens,
        output_tokens: a.output_tokens + u.output_tokens,
        cache_read_input_tokens: a.cache_read_input_tokens + u.cache_read_input_tokens,
        cache_write_input_tokens: a.cache_write_input_tokens + u.cache_write_input_tokens,
    })
}

/// The four model calls of the probe's case `subagent`: two of the main agent, two of the agent it started.
const MAIN_1: Usage = usage(1200, 340, 56_000, 7800);
const MAIN_2: Usage = usage(450, 60, 1000, 200);
const SUB_1: Usage = usage(700, 90, 3000, 400);
const SUB_2: Usage = usage(310, 25, 5000, 50);

// ---- the recorded frames of the 22-patch build ------------------------------------------------------------------------------------

mod frames {
    use super::*;

    fn trace(case: &str) -> Vec<Value> {
        let path = common::repo_root().join(format!(
            "crates/agentd/tests/b791_traces/cline-3.0.71-0022-{case}-usage.jsonl"
        ));
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The `params` of the frames of a trace, with the engine's session id replaced by the test's `s-1`.
    pub fn frames(case: &str) -> Vec<Value> {
        trace(case)
            .into_iter()
            .skip(1)
            .map(|mut frame| {
                assert_eq!(frame["method"], "session/update", "{frame}");
                let mut params = frame["params"].take();
                params["sessionId"] = Value::from("s-1");
                params
            })
            .collect()
    }

    /// The traces are records of the 22-patch build: a later patch of the series does not change what they are from.
    #[test]
    fn i1290_the_traces_name_the_build_they_are_from() {
        for case in ["subagent", "subagent-error"] {
            let from = &trace(case)[0]["recordedFrom"];
            assert_eq!(from["engine"], "cline");
            assert_eq!(from["version"], "3.0.71");
            assert_eq!(
                from["seriesTree"].as_str().map(|t| &t[..12]),
                Some("63d3bca6a956"),
                "the tree of the 22-patch series ({case})"
            );
        }
    }

    #[test]
    fn i1290_the_figures_of_a_prompt_with_a_sub_agent_hold_its_calls_and_the_last_one_is_their_sum()
    {
        let read: Vec<Usage> = frames("subagent")
            .iter()
            .map(|f| read_session_usage(&f["update"]).unwrap())
            .collect();
        assert_eq!(
            read,
            [
                MAIN_1,
                sum(&[MAIN_1, SUB_1]),
                sum(&[MAIN_1, SUB_1, SUB_2]),
                usage(2660, 515, 65_000, 8450),
            ]
        );
        assert_eq!(read[3], sum(&[MAIN_1, SUB_1, SUB_2, MAIN_2]));
    }

    #[test]
    fn i1290_a_failed_sub_agents_first_call_stays_in_the_figures() {
        let read: Vec<Usage> = frames("subagent-error")
            .iter()
            .map(|f| read_session_usage(&f["update"]).unwrap())
            .collect();
        assert_eq!(
            read,
            [
                MAIN_1,
                sum(&[MAIN_1, SUB_1]),
                usage(2350, 490, 60_000, 8400),
            ]
        );
    }

    /// The result of a `spawn_agent` call carries that agent's own count as tool output. It is no usage of the update, so nothing adds it.
    #[test]
    fn i1290_the_count_inside_a_spawn_agent_result_is_not_read_as_usage() {
        let update = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t-1", "status": "completed",
            "rawOutput": {"text": "the file says hello", "iterations": 2, "finishReason": "completed",
                "usage": {"inputTokens": 9460, "outputTokens": 115}}});
        assert_eq!(read_usage(&update), None);
        assert_eq!(read_session_usage(&update), None);
        let rec = EventRecorder::new("r1", "direct");
        rec.send_live_usage(Arc::new(|| None));
        let mut collector = DirectCollector::new(rec.clone());
        for f in frames("subagent") {
            collector.on_notification("session/update", &f);
        }
        collector.on_notification(
            "session/update",
            &json!({"sessionId": "s-1", "update": update}),
        );
        assert_eq!(collector.usage(), None);
        assert_eq!(rec.live_usage(), Some(usage(2660, 515, 65_000, 8450)));
    }
}

// ---- the rounds log against the answers, with the times given ---------------------------------------------------------------------

/// The lines with the numbers the observer gives them: the starts and the ends of one engine process, each from 1.
fn numbered(lines: &[String]) -> Vec<String> {
    let (mut starts, mut ends) = (0, 0);
    lines
        .iter()
        .map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap();
            let n = if v["ev"] == "start" {
                &mut starts
            } else {
                &mut ends
            };
            *n += 1;
            v["n"] = json!(*n);
            v.to_string()
        })
        .collect()
}

fn start_line(run: &str, t: u64) -> String {
    json!({"ev": "start", "n": 1, "t": t, "runId": run}).to_string()
}

/// The end line of the observer: its input holds both cache counts.
fn end_line(run: &str, t: u64, status: &str, u: Usage) -> String {
    json!({"ev": "end", "n": 1, "t": t, "runId": run, "status": status, "iterations": 1,
        "inputTokens": u.input_tokens + u.cache_read_input_tokens + u.cache_write_input_tokens,
        "outputTokens": u.output_tokens, "cacheReadTokens": u.cache_read_input_tokens,
        "cacheWriteTokens": u.cache_write_input_tokens, "text": ""})
    .to_string()
}

/// What the goal module holds after it read `lines` of a rounds log, in one read or in one read per line.
fn read(o: &mut OutsideUsage, label: &str, lines: &[String], line_by_line: bool) {
    let path = common::scratch(label).join("rounds.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    let mut reader = RoundsReader::new(path);
    let lines = numbered(lines);
    let step = if line_by_line { 1 } else { lines.len() };
    for part in lines.chunks(step) {
        writeln!(file, "{}", part.join("\n")).unwrap();
        for run in reader.poll().usage {
            o.run_ended(run);
        }
    }
}

/// One prompt from 100 to 200 answered with `answer`, and the lines of the log.
fn one_prompt(label: &str, answer: Usage, lines: &[String]) -> Option<Usage> {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(answer));
    read(&mut o, label, lines, false);
    let at_once = o.total();
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(answer));
    read(&mut o, label, lines, true);
    assert_eq!(o.total(), at_once, "the reads of the log do not matter");
    at_once
}

#[test]
fn i1290_a_sub_agent_that_ended_inside_the_answered_prompt_adds_nothing() {
    let main = sum(&[MAIN_1, MAIN_2]);
    let sub = sum(&[SUB_1, SUB_2]);
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("sub", 150, "completed", sub),
        end_line("main", 190, "completed", main),
    ];
    assert_eq!(
        one_prompt("i1290-inside", sum(&[main, sub]), &lines),
        None,
        "the answer holds every call"
    );
}

#[test]
fn i1290_a_sub_agent_that_ends_after_the_answer_adds_only_the_calls_the_answer_does_not_hold() {
    // The main agent and the sub-agent's first call are in the answer; its second call ended after it.
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "completed", MAIN_1),
        end_line("sub", 260, "completed", sum(&[SUB_1, SUB_2])),
    ];
    assert_eq!(
        one_prompt("i1290-late", sum(&[MAIN_1, SUB_1]), &lines),
        Some(SUB_2)
    );
}

#[test]
fn i1290_two_sub_agents_that_end_after_the_answer_count_each_call_once() {
    let lines = [
        start_line("main", 101),
        start_line("left", 120),
        start_line("right", 121),
        end_line("main", 190, "completed", MAIN_1),
        end_line("left", 260, "completed", sum(&[SUB_1, SUB_2])),
        end_line("right", 270, "completed", sum(&[SUB_1, MAIN_2])),
    ];
    assert_eq!(
        one_prompt("i1290-two", sum(&[MAIN_1, SUB_1, SUB_1]), &lines),
        Some(sum(&[SUB_2, MAIN_2]))
    );
}

#[test]
fn i1290_a_cancelled_prompt_with_a_running_sub_agent_counts_each_call_once() {
    // The cancel ends the prompt with the usage so far; the aborted sub-agent's end line comes a moment later and holds its finished call.
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 199, "aborted", MAIN_1),
        end_line("sub", 203, "aborted", SUB_1),
    ];
    assert_eq!(
        one_prompt("i1290-cancel", sum(&[MAIN_1, SUB_1]), &lines),
        None
    );
}

#[test]
fn i1290_a_cancelled_prompt_whose_own_run_ends_after_the_answer_counts_each_call_once() {
    // One helper had ended before the cancel; the main agent's run and a second helper, begun after the first one ended, end after the answer.
    let lines = [
        start_line("main", 101),
        start_line("first", 110),
        end_line("first", 130, "completed", SUB_2),
        start_line("second", 150),
        end_line("main", 203, "aborted", MAIN_1),
        end_line("second", 204, "aborted", SUB_1),
    ];
    assert_eq!(
        one_prompt("i1290-cancel-main", sum(&[MAIN_1, SUB_1, SUB_2]), &lines),
        None
    );
}

/// The engine's own round begins when the prompt's run has ended, often before the answer is read. It is no run beside the prompt's, so all
/// of it is added, whatever the answer says beyond the runs that ended in it.
#[test]
fn i1290_a_round_that_begins_before_the_answer_is_read_is_added_in_full_with_its_sub_agent() {
    let lines = [
        start_line("main", 101),
        end_line("main", 190, "completed", MAIN_1),
        start_line("round", 190),
        start_line("sub", 195),
        end_line("sub", 250, "completed", SUB_1),
        end_line("round", 300, "completed", MAIN_2),
    ];
    assert_eq!(
        one_prompt("i1290-round", sum(&[MAIN_1, SUB_2]), &lines),
        Some(sum(&[SUB_1, MAIN_2]))
    );
}

/// A prompt that ended in an error, or a try the retry loop dropped, reported nothing that counts: its runs are added in full, the sub-agent
/// that ends after it too.
#[test]
fn i1290_a_rejected_or_dropped_prompt_leaves_every_call_of_its_agents_to_the_log() {
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "failed", MAIN_1),
        end_line("sub", 260, "completed", sum(&[SUB_1, SUB_2])),
    ];
    let every = Some(sum(&[MAIN_1, SUB_1, SUB_2]));
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, None);
    read(&mut o, "i1290-rejected", &lines, false);
    assert_eq!(o.total(), every, "the prompt ended in an error");
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(sum(&[MAIN_1, SUB_1])));
    o.try_dropped();
    read(&mut o, "i1290-dropped", &lines, false);
    assert_eq!(o.total(), every, "the try was dropped");
}

/// A sub-agent that outlives its prompt and ends inside the next one: its first call is in the first answer, its second in none, its third in
/// the second answer.
#[test]
fn i1290_a_sub_agent_that_ends_inside_the_next_prompt_counts_each_call_once() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(sum(&[MAIN_1, SUB_1])));
    o.prompt_sent(2, 300);
    o.prompt_replied(2, 400, Some(sum(&[MAIN_2, SUB_1])));
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "completed", MAIN_1),
        start_line("next", 301),
        end_line("sub", 350, "completed", sum(&[SUB_1, SUB_2, SUB_1])),
        end_line("next", 390, "completed", MAIN_2),
    ];
    read(&mut o, "i1290-next", &lines, true);
    assert_eq!(o.total(), Some(SUB_2));
}

/// The sub-agent of the first prompt ends when the second prompt is out and its own run has not begun: for a moment no run is open. The second
/// prompt's run is still that prompt's, so its own late sub-agent counts once, and the round after it is added in full.
#[test]
fn i1290_a_moment_without_a_run_before_the_prompts_own_run_makes_it_no_round() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(sum(&[MAIN_1, SUB_1])));
    o.prompt_sent(2, 300);
    o.prompt_replied(2, 400, Some(sum(&[MAIN_2, SUB_1])));
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "completed", MAIN_1),
        end_line("sub", 301, "completed", SUB_1),
        start_line("next", 302),
        start_line("late", 320),
        end_line("next", 390, "completed", MAIN_2),
        end_line("late", 460, "completed", sum(&[SUB_1, SUB_2])),
        start_line("round", 470),
        end_line("round", 500, "completed", MAIN_1),
    ];
    read(&mut o, "i1290-moment", &lines, true);
    assert_eq!(o.total(), Some(sum(&[SUB_2, MAIN_1])));
}

/// A sub-agent of the first prompt is open when the second prompt's run begins. The round after that run, begun before the answer was read, is a
/// round all the same and is added in full.
#[test]
fn i1290_a_round_after_a_prompt_that_met_an_open_sub_agent_is_added_in_full() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(sum(&[MAIN_1, SUB_1])));
    o.prompt_sent(2, 300);
    // The answer holds more than the runs that ended in its window show.
    o.prompt_replied(2, 400, Some(sum(&[MAIN_2, SUB_2, SUB_1])));
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "completed", MAIN_1),
        start_line("next", 301),
        end_line("sub", 350, "completed", sum(&[SUB_1, SUB_2])),
        end_line("next", 390, "completed", MAIN_2),
        start_line("round", 391),
        end_line("round", 500, "completed", MAIN_1),
    ];
    read(&mut o, "i1290-round-after", &lines, true);
    assert_eq!(o.total(), Some(MAIN_1));
}

/// Two sub-agents outlive the first answer, and one of them the second prompt's start. What the first answer holds is taken off the one that
/// ends first, so the other can still meet its call in the second answer.
#[test]
fn i1290_what_an_answer_holds_is_taken_off_the_run_that_ends_first() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(sum(&[MAIN_1, SUB_1])));
    o.prompt_sent(2, 300);
    o.prompt_replied(2, 400, Some(sum(&[MAIN_2, SUB_2])));
    let lines = [
        start_line("main", 101),
        start_line("long", 120),
        start_line("short", 130),
        end_line("main", 190, "completed", MAIN_1),
        end_line("short", 250, "completed", SUB_1),
        start_line("next", 301),
        end_line("long", 350, "completed", SUB_2),
        end_line("next", 390, "completed", MAIN_2),
    ];
    read(&mut o, "i1290-order", &lines, true);
    assert_eq!(o.total(), None, "both answers hold every call");
}

/// The log is the engine user's to write: the reader keeps the starts of 4,096 open runs. A run begun beyond them is matched by its end alone, so
/// nothing is taken off it.
#[test]
fn i1290_the_starts_of_open_runs_are_kept_up_to_a_bound() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(SUB_1));
    let mut lines: Vec<String> = (0..4096)
        .map(|i| start_line(&format!("r{i}"), 101))
        .collect();
    lines.push(start_line("beyond", 110));
    lines.push(end_line("beyond", 260, "completed", SUB_1));
    let path = common::scratch("i1290-bound").join("rounds.jsonl");
    std::fs::write(&path, numbered(&lines).join("\n") + "\n").unwrap();
    read_to_end(&mut RoundsReader::new(path), 64, |p| {
        for run in p.usage {
            o.run_ended(run);
        }
    });
    assert_eq!(o.total(), Some(SUB_1));
}

/// A sub-agent was cut off before its end line, so the answer holds a call that no line shows. It is taken off no run that was not open while the
/// prompt was: not off the round begun after the answer, though the sub-agent still reads as open beside it.
#[test]
fn i1290_a_call_no_line_shows_is_not_taken_off_a_round_begun_after_the_answer() {
    let lines = [
        start_line("main", 101),
        start_line("cut-off", 120),
        end_line("main", 190, "completed", MAIN_1),
        start_line("round", 210),
        end_line("round", 300, "completed", MAIN_2),
    ];
    assert_eq!(
        one_prompt("i1290-cut-off", sum(&[MAIN_1, SUB_1]), &lines),
        Some(MAIN_2)
    );
}

/// The same call is not taken off the run of an earlier prompt that ended in an error either.
#[test]
fn i1290_a_call_no_line_shows_is_not_taken_off_a_run_that_ended_before_the_prompt() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, None);
    o.prompt_sent(2, 300);
    o.prompt_replied(2, 400, Some(sum(&[MAIN_2, SUB_1])));
    let lines = [
        start_line("failed", 101),
        end_line("failed", 190, "failed", MAIN_1),
        start_line("main", 301),
        start_line("cut-off", 320),
        end_line("main", 390, "completed", MAIN_2),
    ];
    read(&mut o, "i1290-cut-off-later", &lines, true);
    assert_eq!(o.total(), Some(MAIN_1));
}

/// The engine died with a sub-agent open and was started again: the new process numbers its runs from 1, and its rounds are no part of the old
/// process's prompt.
#[test]
fn i1290_a_run_the_old_process_left_open_takes_nothing_from_the_new_processs_runs() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, Some(MAIN_1));
    let path = common::scratch("i1290-restart").join("rounds.jsonl");
    let old = numbered(&[
        start_line("run-1", 101),
        end_line("run-1", 190, "completed", MAIN_1),
        start_line("run-2", 195),
    ]);
    let new = numbered(&[
        start_line("run-1", 300),
        start_line("run-2", 310),
        end_line("run-2", 330, "completed", SUB_1),
        end_line("run-1", 340, "completed", MAIN_2),
    ]);
    std::fs::write(&path, [old, new].concat().join("\n") + "\n").unwrap();
    for run in RoundsReader::new(path).poll().usage {
        o.run_ended(run);
    }
    assert_eq!(o.total(), Some(sum(&[SUB_1, MAIN_2])));
}

/// The old process also leaves no run open beside those of the new one: the round after the new process's prompt, whose own run ended without
/// counts, is added in full.
#[test]
fn i1290_a_run_the_old_process_left_open_does_not_join_the_new_processs_round_to_its_prompt() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    o.prompt_replied(1, 200, None);
    o.prompt_sent(2, 300);
    o.prompt_replied(2, 400, Some(MAIN_1));
    let old = numbered(&[start_line("old", 101)]);
    let new = numbered(&[
        start_line("main", 301),
        json!({"ev": "end", "n": 1, "t": 390, "runId": "main", "status": "completed", "iterations": 1, "text": ""}).to_string(),
        start_line("round", 391),
        end_line("round", 500, "completed", MAIN_2),
    ]);
    let path = common::scratch("i1290-restart-round").join("rounds.jsonl");
    std::fs::write(&path, [old, new].concat().join("\n") + "\n").unwrap();
    for run in RoundsReader::new(path).poll().usage {
        o.run_ended(run);
    }
    assert_eq!(o.total(), Some(MAIN_2));
}

/// The prompt's own run ended without counts: the round after it, begun before the answer was read, is still added in full.
#[test]
fn i1290_a_prompts_run_that_ended_without_counts_takes_nothing_from_the_round_after_it() {
    let lines = [
        start_line("main", 101),
        json!({"ev": "end", "n": 1, "t": 190, "runId": "main", "status": "completed", "iterations": 1, "text": ""}).to_string(),
        start_line("round", 190),
        end_line("round", 300, "completed", MAIN_2),
    ];
    assert_eq!(one_prompt("i1290-no-counts", MAIN_1, &lines), Some(MAIN_2));
}

/// The live figure takes the modules' part from the same sum, so it does not run ahead of the engine's own session figure either.
#[test]
fn i1290_the_live_figure_counts_a_sub_agent_that_ends_after_the_answer_once() {
    let mut o = OutsideUsage::default();
    o.prompt_sent(1, 100);
    // The answer holds the first three calls of the trace; the fourth ends after it.
    let answer = sum(&[MAIN_1, SUB_1, SUB_2]);
    o.prompt_replied(1, 200, Some(answer));
    let lines = [
        start_line("main", 101),
        start_line("sub", 120),
        end_line("main", 190, "completed", MAIN_1),
        end_line("sub", 260, "completed", sum(&[SUB_1, SUB_2, MAIN_2])),
    ];
    read(&mut o, "i1290-live", &lines, false);
    let rec = EventRecorder::new("r1", "direct");
    let outside = o.total();
    rec.send_live_usage(Arc::new(move || outside));
    rec.note_tally(Some(answer));
    let mut collector = DirectCollector::new(rec.clone());
    for f in frames::frames("subagent") {
        collector.on_notification("session/update", &f);
    }
    assert_eq!(rec.live_usage(), Some(usage(2660, 515, 65_000, 8450)));
}

// ---- whole runs: the real driver and goal module against the fake engine, the observer's lines written by the test ---------------------

mod whole {
    use super::*;
    use agentd::BoxFuture;
    use agentd::acp::Dir;
    use agentd::direct::hooks::StartupCtx;
    use harness_protocol::api::internal::PendingControl;
    use harness_protocol::direct::DirectOutcome;

    /// The words of the round that completes the goal, and what it used.
    const LAST_WORDS: &str = "Goal marked complete.";
    const ROUND: Usage = usage(7, 11, 900, 13);

    /// When the sub-agent's end line comes.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Ends {
        BeforeTheAnswer,
        AfterTheAnswer,
    }

    /// Writes what the engine's observer writes for a prompt whose agent starts a sub-agent: both start lines when the prompt goes out, the
    /// main agent's end line before the answer is read, and the sub-agent's end line before or after it; then the two lines of the engine's
    /// own round, when the run has one. With `cancel` it is the user too: at
    /// the engine's first tool call it cancels, and it lets the engine answer when `session/cancel` was written.
    struct Observer {
        rounds: PathBuf,
        ends: Ends,
        main: Usage,
        sub: Usage,
        status: &'static str,
        cancel: Option<PathBuf>,
        controls: Mutex<Option<Arc<agentd::events::TurnControls>>>,
    }

    /// Appends a line under the next number of its kind.
    fn append(path: &Path, line: &str) {
        let mut lines: Vec<String> = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        lines.push(line.to_string());
        let line = numbered(&lines).pop().unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    impl DirectHook for Observer {
        fn name(&self) -> &'static str {
            "writes-the-observers-lines"
        }
        fn on_startup<'a, 'b: 'a>(
            &'a self,
            ctx: &'a mut StartupCtx<'b>,
        ) -> BoxFuture<'a, Result<(), String>> {
            *self.controls.lock().unwrap() = Some(ctx.env.controls.clone());
            Box::pin(async { Ok(()) })
        }
        fn on_wire(&self, w: &Wire<'_>) {
            let method = w.msg["method"].as_str().unwrap_or_default();
            if method == "session/prompt" {
                append(&self.rounds, &start_line("main", now_ms()));
                append(&self.rounds, &start_line("sub", now_ms()));
            } else if method == "session/cancel" {
                if let Some(steps) = &self.cancel {
                    std::fs::write(steps, "1000000\n").unwrap();
                }
            } else if self.cancel.is_some()
                && w.msg["params"]["update"]["sessionUpdate"] == "tool_call"
                && let Some(c) = self.controls.lock().unwrap().take()
            {
                c.deliver(&[PendingControl::Cancel]);
            } else if w.msg["params"]["update"]["title"]
                .as_str()
                .is_some_and(|t| t.starts_with("mark_goal_complete"))
            {
                append(&self.rounds, &start_line("round", now_ms()));
            } else if w.msg["params"]["update"]["content"]["text"] == LAST_WORDS {
                append(
                    &self.rounds,
                    &end_line("round", now_ms(), "completed", ROUND),
                );
            } else if w.msg["result"]["stopReason"].is_string() {
                append(
                    &self.rounds,
                    &end_line("main", now_ms(), self.status, self.main),
                );
                if self.ends == Ends::BeforeTheAnswer {
                    append(
                        &self.rounds,
                        &end_line("sub", now_ms(), self.status, self.sub),
                    );
                }
            }
        }
        fn on_event(&self, event: &Event<'_>) {
            if matches!(event, Event::PromptReplied(_)) && self.ends == Ends::AfterTheAnswer {
                // The goal module took the answer's time before this module was told of it.
                std::thread::sleep(Duration::from_millis(5));
                append(
                    &self.rounds,
                    &end_line("sub", now_ms(), self.status, self.sub),
                );
            }
        }
    }

    fn settings() -> GoalSettings {
        let m: BTreeMap<String, String> = [
            (
                "AGENTD_GOAL_PLUGIN_DIR",
                common::plugin_folder().display().to_string(),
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
        GoalSettings::from_lookup(&|k| m.get(k).cloned())
    }

    /// A scenario of the fake engine in a folder of the test: the handshake and the edits of `writes_files`, and an answer with this stop
    /// reason and usage.
    fn scenario(dir: &Path, stop: &str, answer: Usage) {
        let from =
            common::repo_root().join("fixtures/engines/fake-acp/transcripts/direct/writes_files");
        std::fs::copy(from.join("handshake.jsonl"), dir.join("handshake.jsonl")).unwrap();
        let turn = std::fs::read_to_string(from.join("turn-1.jsonl")).unwrap();
        let mut lines: Vec<Value> = turn
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|l| l["message"]["params"]["update"]["sessionUpdate"] != "usage_update")
            .collect();
        let last = lines.last_mut().unwrap();
        assert!(last["message"]["result"].is_object(), "{last}");
        last["message"]["result"] = json!({"stopReason": stop, "usage": {
            "inputTokens": answer.input_tokens, "outputTokens": answer.output_tokens,
            "cachedReadTokens": answer.cache_read_input_tokens,
            "cachedWriteTokens": answer.cache_write_input_tokens}});
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(dir.join("turn-1.jsonl"), text.join("\n") + "\n").unwrap();
        // The engine's observer writes nothing: the log holds the test's lines. A cancelled run ends with its prompt; the others go on with
        // one round of the engine's own that completes the goal, begun 300 ms after the answer as a real round waits for its first call.
        let script = if stop == "cancelled" {
            json!({"claim": false, "observer": false, "rounds": []})
        } else {
            json!({"observer": false, "rounds": [{"text": LAST_WORDS, "delay_ms": 300, "complete": "all done"}]})
        };
        std::fs::write(dir.join("goal.json"), script.to_string()).unwrap();
    }

    fn rounds_of(d: &Direct) -> PathBuf {
        d.agent_data()
            .join("data/plugins/harness-rounds/rounds.jsonl")
    }

    async fn run(d: &Direct, module: Arc<dyn DirectHook>) -> Option<Usage> {
        let goal = GoalHook::for_engine("cline", settings())
            .expect("the plugin folder is in the repository");
        let deps = Deps {
            hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>, module])),
            ..Deps::default()
        };
        let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
        let used = d.summary().usage;
        assert_eq!(resp.usage, used, "turn-complete and the summary agree");
        used
    }

    async fn observed(label: &str, ends: Ends, cancel: bool, answer: Usage) -> (Direct, Usage) {
        let dir = common::scratch(label);
        scenario(&dir, if cancel { "cancelled" } else { "end_turn" }, answer);
        let mut engine_env = vec![("FAKE_ACP_SCENARIO", dir.display().to_string())];
        let steps = dir.join("steps");
        if cancel {
            // Its two edits (messages 1 to 4) and its words (5) go out; the answer waits for the cancel.
            std::fs::write(&steps, "5\n").unwrap();
            engine_env.push(("FAKE_ACP_STEP_FILE", steps.display().to_string()));
        }
        let d = Direct::start(Opts {
            engine_env,
            timeout_s: 60,
            ..Opts::default()
        })
        .await;
        let module = Arc::new(Observer {
            rounds: rounds_of(&d),
            ends,
            main: if cancel {
                MAIN_1
            } else {
                sum(&[MAIN_1, MAIN_2])
            },
            sub: if cancel { SUB_1 } else { sum(&[SUB_1, SUB_2]) },
            status: if cancel { "aborted" } else { "completed" },
            cancel: cancel.then_some(steps),
            controls: Mutex::new(None),
        });
        let used = run(&d, module).await.expect("the run has a usage");
        let log = std::fs::read_to_string(rounds_of(&d)).unwrap();
        assert_eq!(
            log.lines().count(),
            if cancel { 4 } else { 6 },
            "TRIGGER PRESENT is not shown: the log holds other lines than the test's: {log}"
        );
        assert_eq!(
            d.prompts_received().len(),
            1,
            "TRIGGER PRESENT is not shown: {:?}",
            d.prompts_received()
        );
        (d, used)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1290_a_run_whose_sub_agent_completed_inside_the_prompt_used_what_its_answer_says() {
        let every = sum(&[MAIN_1, SUB_1, SUB_2, MAIN_2]);
        let (_d, used) = observed("i1290-run-in", Ends::BeforeTheAnswer, false, every).await;
        assert_eq!(used, sum(&[every, ROUND]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1290_a_run_whose_sub_agent_ended_after_the_answer_counts_each_call_once() {
        // The sub-agent's second call ended after the answer.
        let answer = sum(&[MAIN_1, SUB_1, MAIN_2]);
        let (_d, used) = observed("i1290-run-late", Ends::AfterTheAnswer, false, answer).await;
        assert_eq!(used, sum(&[MAIN_1, SUB_1, SUB_2, MAIN_2, ROUND]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1290_a_run_the_user_cancelled_with_a_sub_agent_running_counts_each_call_once() {
        let answer = sum(&[MAIN_1, SUB_1]);
        let (d, used) = observed("i1290-run-cancel", Ends::AfterTheAnswer, true, answer).await;
        assert_eq!(
            d.summary().outcome,
            DirectOutcome::StoppedByUser,
            "TRIGGER PRESENT is not shown: {}",
            d.engine_trace()
        );
        assert_eq!(used, answer);
    }

    /// Writes the observer's lines of a run whose own round starts a sub-agent: the prompt's run, then the round, whose sub-agent begins and
    /// ends inside it. The fake engine's observer is off: two writers of one file would mix their lines, which the engine's one process does not.
    struct InTheRound {
        rounds: PathBuf,
        wrote: Mutex<bool>,
    }

    impl DirectHook for InTheRound {
        fn name(&self) -> &'static str {
            "starts-a-sub-agent-in-the-round"
        }
        fn on_wire(&self, w: &Wire<'_>) {
            let update = &w.msg["params"]["update"];
            let title = update["title"].as_str().unwrap_or_default();
            if w.msg["method"] == "session/prompt" {
                append(&self.rounds, &start_line("main", now_ms()));
            } else if w.dir == Dir::FromEngine && title.starts_with("spawn_agent") {
                *self.wrote.lock().unwrap() = true;
                append(&self.rounds, &start_line("round", now_ms()));
                append(&self.rounds, &start_line("sub", now_ms()));
                append(
                    &self.rounds,
                    &end_line("sub", now_ms(), "completed", sum(&[SUB_1, SUB_2])),
                );
            } else if update["content"]["text"] == LAST_WORDS {
                append(
                    &self.rounds,
                    &end_line("round", now_ms(), "completed", MAIN_2),
                );
            } else if w.msg["result"]["stopReason"].is_string() {
                append(
                    &self.rounds,
                    &end_line("main", now_ms(), "completed", MAIN_1),
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn i1290_a_goal_round_that_starts_a_sub_agent_adds_both_agents_calls_once() {
        let dir = common::scratch("i1290-run-round");
        let script = json!({
            "transcripts": "writes_files",
            "observer": false,
            "first": {"text": "Added the note.", "iterations": 1,
                "edit": {"path": "src/i1290_note.py", "text": "NOTE = 1\n"},
                "usage": {"input": 1200, "output": 340, "cacheRead": 56_000, "cacheWrite": 7800}},
            // As a real round it waits for its first model call, so it does not end in the moment the prompt is answered.
            "rounds": [{"text": LAST_WORDS, "delay_ms": 300, "iterations": 2, "complete": "all done",
                "tools": [{"title": "spawn_agent: Read note.txt", "kind": "think"}],
                "usage": {"input": 450, "output": 60, "cacheRead": 1000, "cacheWrite": 200}}]});
        std::fs::write(dir.join("goal.json"), script.to_string()).unwrap();
        let d = Direct::start(Opts {
            engine_env: vec![("FAKE_ACP_SCENARIO", dir.display().to_string())],
            timeout_s: 60,
            ..Opts::default()
        })
        .await;
        let module = Arc::new(InTheRound {
            rounds: rounds_of(&d),
            wrote: Mutex::new(false),
        });
        let used = run(&d, module.clone()).await;
        assert!(
            *module.wrote.lock().unwrap(),
            "TRIGGER PRESENT is not shown: {}",
            d.engine_trace()
        );
        assert_eq!(used, Some(sum(&[MAIN_1, MAIN_2, SUB_1, SUB_2])));
    }
}
