#![allow(clippy::unwrap_used)]

use agentd::acp::Dir;
use agentd::direct::transcript::pipeline::{Line, Pipeline, WireMsg};
use agentd::direct::transcript::settings::Settings;
use harness_core::redact::Redactor;
use serde_json::{Value, json};
use std::time::Instant;

fn msg(dir: Dir, value: Value) -> WireMsg {
    WireMsg {
        dir,
        value,
        stale: false,
        at: 1_790_000_000,
    }
}

fn update(sid: &str, u: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}})
}

/// Feeds the messages of a session started after the unanswered load: its own request and answer, then one prompt with a tool call and a
/// message, and the prompt's answer.
fn later_session(p: &mut Pipeline, r: &Redactor, now: Instant, first_id: u64) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut feed = |p: &mut Pipeline, dir: Dir, v: Value| lines.extend(p.feed(r, now, msg(dir, v)));
    feed(
        p,
        Dir::ToEngine,
        json!({"jsonrpc": "2.0", "id": first_id, "method": "session/new", "params": {"cwd": "/w", "mcpServers": []}}),
    );
    feed(
        p,
        Dir::FromEngine,
        json!({"jsonrpc": "2.0", "id": first_id, "result": {"sessionId": "sess-2"}}),
    );
    feed(
        p,
        Dir::ToEngine,
        json!({"jsonrpc": "2.0", "id": first_id + 1, "method": "session/prompt", "params": {"sessionId": "sess-2", "prompt": [{"type": "text", "text": "go"}]}}),
    );
    feed(
        p,
        Dir::FromEngine,
        update(
            "sess-2",
            json!({"sessionUpdate": "tool_call", "toolCallId": "new-1", "title": "NEW-TOOL", "status": "completed"}),
        ),
    );
    feed(
        p,
        Dir::FromEngine,
        update(
            "sess-2",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "NEW-WORK"}}),
        ),
    );
    feed(
        p,
        Dir::FromEngine,
        json!({"jsonrpc": "2.0", "id": first_id + 1, "result": {"stopReason": "end_turn"}}),
    );
    lines
}

fn text(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|l| String::from_utf8_lossy(&l.bytes).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn load(p: &mut Pipeline, r: &Redactor, now: Instant, id: u64) {
    p.feed(
        r,
        now,
        msg(
            Dir::ToEngine,
            json!({"jsonrpc": "2.0", "id": id, "method": "session/load", "params": {"sessionId": "sess-1", "cwd": "/w", "mcpServers": []}}),
        ),
    );
}

/// The load gets no answer within the step's time, and agentd starts today's fresh session on the same process: its updates are stored.
#[test]
fn d277rfix_a_load_with_no_reply_followed_by_session_new_stores_the_later_updates() {
    let r = Redactor::new(Vec::new());
    let now = Instant::now();
    let mut p = Pipeline::new(Settings::default(), now);
    load(&mut p, &r, now, 7);
    let lines = later_session(&mut p, &r, now, 8);
    let all = text(&lines);
    assert!(
        all.contains("NEW-TOOL"),
        "the tool call of the fresh session is stored: {all}"
    );
    assert!(
        all.contains("NEW-WORK"),
        "the message of the fresh session is stored: {all}"
    );
    assert_eq!(p.stats().excluded, 0, "{:?}", p.stats());
}

/// The pipe closes during the load and the new process sends an update before agentd's next request (`initialize` alone ends the load):
/// it cannot be the old load's replay, and it is stored.
#[test]
fn d277rfix_an_update_after_a_new_initialize_is_stored_without_a_session_new() {
    let r = Redactor::new(Vec::new());
    let now = Instant::now();
    let mut p = Pipeline::new(Settings::default(), now);
    load(&mut p, &r, now, 7);
    p.feed(
        &r,
        now,
        msg(
            Dir::ToEngine,
            json!({"jsonrpc": "2.0", "id": 8, "method": "initialize", "params": {"protocolVersion": 1}}),
        ),
    );
    let lines = p.feed(
        &r,
        now,
        msg(
            Dir::FromEngine,
            update(
                "sess-9",
                json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "AFTER-INIT"}}),
            ),
        ),
    );
    let mut all = text(&lines);
    all.push_str(&text(&p.feed(
        &r,
        now,
        msg(
            Dir::FromEngine,
            json!({"jsonrpc": "2.0", "id": 8, "result": {"protocolVersion": 1}}),
        ),
    )));
    assert!(
        all.contains("AFTER-INIT"),
        "the update after the restart is stored: {all}"
    );
    assert_eq!(p.stats().excluded, 0, "{:?}", p.stats());
}

/// The pipe closes during the load and the next session starts in a new process (`initialize`): the answer to the old load can never come,
/// and the updates of the new process's session are stored.
#[test]
fn d277rfix_a_load_cut_off_by_a_new_initialize_stores_the_later_updates() {
    let r = Redactor::new(Vec::new());
    let now = Instant::now();
    let mut p = Pipeline::new(Settings::default(), now);
    load(&mut p, &r, now, 7);
    p.feed(
        &r,
        now,
        msg(
            Dir::ToEngine,
            json!({"jsonrpc": "2.0", "id": 8, "method": "initialize", "params": {"protocolVersion": 1}}),
        ),
    );
    p.feed(
        &r,
        now,
        msg(
            Dir::FromEngine,
            json!({"jsonrpc": "2.0", "id": 8, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}}),
        ),
    );
    let lines = later_session(&mut p, &r, now, 9);
    let all = text(&lines);
    assert!(
        all.contains("NEW-TOOL"),
        "the tool call after the restart is stored: {all}"
    );
    assert!(
        all.contains("NEW-WORK"),
        "the message after the restart is stored: {all}"
    );
    assert_eq!(p.stats().excluded, 0, "{:?}", p.stats());
}
