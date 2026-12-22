//! Issue 1335: the frames Cline fork patch 0020 sends. After each model call of a turn the compiled Cline of the 20-patch series sends a
//! `session/update` whose `update` is `session_info_update` with the session's running totals under `_meta.harness.sessionUsage`, input
//! uncached, before the prompt's answer. `b791_traces/cline-3.0.71-0020-session-usage.jsonl` holds the two such frames of the maintainers'
//! probe of that build, byte for byte, after a first line that names the build. These tests feed them to the reader of the session figure and
//! to the collector, as `i1335_live_usage.rs` feeds its hand-written frames.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::acp::{AcpHandler, read_session_usage, read_usage};
use agentd::direct::collector::DirectCollector;
use agentd::events::EventRecorder;
use harness_protocol::common::Usage;
use serde_json::Value;
use std::sync::Arc;

const TRACE: &str = "crates/agentd/tests/b791_traces/cline-3.0.71-0020-session-usage.jsonl";

/// The figures of the trace's two frames, in order.
const FIRST: Usage = Usage {
    input_tokens: 1200,
    output_tokens: 340,
    cache_read_input_tokens: 56000,
    cache_write_input_tokens: 7800,
};
const SECOND: Usage = Usage {
    input_tokens: 1650,
    output_tokens: 400,
    cache_read_input_tokens: 57000,
    cache_write_input_tokens: 8000,
};

fn trace_lines() -> Vec<Value> {
    let path = common::repo_root().join(TRACE);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect()
}

/// The `params` of each frame of the trace, with the engine's session id replaced by the test's `s-1`.
fn frames() -> Vec<Value> {
    let frames: Vec<Value> = trace_lines()
        .into_iter()
        .skip(1)
        .map(|mut frame| {
            assert_eq!(frame["method"], "session/update", "{frame}");
            let mut params = frame["params"].take();
            params["sessionId"] = Value::from("s-1");
            params
        })
        .collect();
    assert_eq!(frames.len(), 2, "the trace holds two frames");
    frames
}

#[test]
fn i1335p_the_trace_is_of_the_pinned_series() {
    let lock = std::fs::read_to_string(common::repo_root().join("engine/cline/lock.toml")).unwrap();
    let mut in_series = false;
    let mut tree = None;
    for line in lock.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_series = line == "[series]";
        } else if in_series && let Some(v) = line.strip_prefix("tree = ") {
            tree = Some(v.trim_matches('"').to_string());
        }
    }
    let tree = tree.expect("engine/cline/lock.toml has a [series] tree");
    let first = &trace_lines()[0];
    assert_eq!(first["recordedFrom"]["engine"], "cline");
    assert_eq!(first["recordedFrom"]["version"], "3.0.71");
    assert_eq!(
        first["recordedFrom"]["seriesTree"].as_str(),
        Some(tree.as_str()),
        "the trace is of another series than the lock pins"
    );
}

#[test]
fn i1335p_the_first_frame_reads_as_its_four_counts() {
    let first = &frames()[0];
    assert_eq!(first["sessionId"], "s-1");
    let update = &first["update"];
    assert_eq!(update["sessionUpdate"], "session_info_update");
    assert_eq!(read_session_usage(update), Some(FIRST));
    assert_eq!(
        read_usage(update),
        None,
        "the session figure read as the turn's usage"
    );
}

#[test]
fn i1335p_the_frames_raise_the_live_figure_and_a_lower_one_does_not_lower_it() {
    let frames = frames();
    let rec = EventRecorder::new("r1", "direct");
    rec.send_live_usage(Arc::new(|| None));
    let mut collector = DirectCollector::new(rec.clone());
    collector.on_notification("session/update", &frames[0]);
    assert_eq!(rec.live_usage(), Some(FIRST));
    collector.on_notification("session/update", &frames[1]);
    assert_eq!(rec.live_usage(), Some(SECOND));
    collector.on_notification("session/update", &frames[0]);
    assert_eq!(
        rec.live_usage(),
        Some(SECOND),
        "a lower figure lowered the live figure"
    );
    assert_eq!(
        collector.usage(),
        None,
        "a session figure moved the collector's usage"
    );
}
