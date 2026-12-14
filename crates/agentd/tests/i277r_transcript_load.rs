//! Issue 277: the transcript of a load of the saved session after agentd restarted a dead engine. agentd names no live session while the
//! load runs, so the history the engine replays reaches the pipeline marked stale; it is still the replay of a load, counted as history
//! (`excluded`), not as lines of an abandoned session, and nothing of it is stored. A stale line with no load in flight is counted as before.
#![allow(clippy::unwrap_used)]

use agentd::acp::Dir;
use agentd::direct::transcript::pipeline::{Pipeline, WireMsg};
use agentd::direct::transcript::settings::Settings;
use harness_core::redact::Redactor;
use serde_json::{Value, json};
use std::time::Instant;

fn msg(dir: Dir, value: Value, stale: bool) -> WireMsg {
    WireMsg {
        dir,
        value,
        stale,
        at: 1_790_000_000,
    }
}

fn update(u: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": u}})
}

#[test]
fn i277r_a_replay_that_arrives_stale_during_a_load_is_history() {
    let r = Redactor::new(Vec::new());
    let now = Instant::now();
    let mut p = Pipeline::new(Settings::default(), now);
    let mut lines = Vec::new();
    lines.extend(p.feed(
        &r,
        now,
        msg(
            Dir::ToEngine,
            json!({"jsonrpc": "2.0", "id": 7, "method": "session/load", "params": {"sessionId": "sess-1", "cwd": "/w", "mcpServers": []}}),
            false,
        ),
    ));
    for u in [
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "OLD ANSWER"}}),
        json!({"sessionUpdate": "tool_call", "toolCallId": "old", "title": "ls", "status": "completed"}),
    ] {
        lines.extend(p.feed(&r, now, msg(Dir::FromEngine, update(u), true)));
    }
    lines.extend(p.feed(
        &r,
        now,
        msg(
            Dir::FromEngine,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"configOptions": []}}),
            false,
        ),
    ));
    assert_eq!(p.stats().excluded, 2, "{:?}", p.stats());
    assert_eq!(p.stats().stale, 0, "{:?}", p.stats());
    let text = format!("{lines:?}");
    assert!(!text.contains("OLD ANSWER"), "{text}");
    // After the answer a stale line is one of an abandoned session again.
    p.feed(
        &r,
        now,
        msg(
            Dir::FromEngine,
            update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "LATE"}})),
            true,
        ),
    );
    assert_eq!(p.stats().stale, 1);
    assert_eq!(p.stats().excluded, 2);
}
