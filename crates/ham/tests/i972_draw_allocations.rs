//! What a draw of the run screen with 5,000 agents allocates: limits on the number of allocations and on the bytes
//! allocated, for a whole draw (every row of the agent table and the agents card made) and for a draw of a screen that did not
//! change (no row and no card made). The time bounds of `tui_w2.rs` (`five_thousand_agents_draw_in_bounded_time`) miss some work
//! that repeats: every row made twice and a copy of every agent row on each draw pass them (a plain build on Linux read 6.28 and 5.40
//! yardsticks under the bound of 6.7; the card made twice read 8.56 and failed). These counts catch all three. They are counted on
//! the drawing thread alone, so the other work of a crowded machine does not move them.
//!
//! The counting allocator is the test dependency `allocation-counter` (the workspace forbids `unsafe_code`, which an allocator of
//! our own needs). It replaces the global allocator of this test program only, so the timed draws of `tui_w2` are not slowed by it.
#![allow(clippy::unwrap_used)]

use allocation_counter::{AllocationInfo, measure};
use ham::tui::{App, DirectSettings, Msg};
use harness_protocol::api::v1::EventsPage;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RUN: &str = "01K6A0000000000000000000R1";
const AGENTS: u64 = 5000;

// The limits, each the midpoint between what the unbroken product counts and the smallest count of a broken one that
// it must catch, as the draw bound of `tui_w2.rs` is set. Counted on Linux at the base of this test, the same in every run:
//
//   draw at 80x24                 whole draw: allocations, bytes   unchanged screen: allocations, bytes
//   the unbroken product          280,370    19,299,124            10,257    880,519
//   every agent row made twice    450,370    23,960,014            10,257    880,519
//   the agents card made twice    280,407    25,494,329            10,257    880,519
//   every agent row copied        300,371    20,145,514            30,258    1,726,909
//
// A row made twice misses both limits of a whole draw, the card made twice its bytes, and a copy of every agent row on each draw
// both limits of the unchanged screen. A change of the run screen moves the counts: the line the test prints says by how much.

/// The most allocations a whole draw of 5,000 agents at 80x24 may make: between 280,370 and the 450,370 of every row made twice.
const WHOLE_DRAW_ALLOCATIONS: u64 = 365_000;
/// The most bytes a whole draw of 5,000 agents at 80x24 may allocate: between 19.30 MB and the 23.96 MB of every row made twice
/// (the card made twice allocates 25.49 MB).
const WHOLE_DRAW_BYTES: u64 = 21_600_000;
/// The most allocations a draw of the unchanged screen of 5,000 agents at 80x24 may make: between 10,257 and the 30,258 of a copy
/// of every agent row.
const UNCHANGED_DRAW_ALLOCATIONS: u64 = 20_000;
/// The most bytes a draw of the unchanged screen of 5,000 agents at 80x24 may allocate: between 0.88 MB and the 1.73 MB of a copy
/// of every agent row.
const UNCHANGED_DRAW_BYTES: u64 = 1_300_000;

/// Event `n` (ids sort by `n`): an agent's own event when `agent` is set, else a harness event.
fn env(n: u32, t: EventType, agent: Option<&str>, v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01K6A000000000000000{n:06}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: agent.map(str::to_string),
        seq: 0,
        ts: "2026-09-27T09:00:00Z".into(),
        event_type: t,
        authority: if agent.is_some() {
            Authority::Agent
        } else {
            Authority::Harness
        },
        payload: Payload::Inline { value: v },
    }
}

fn pages(events: Vec<Envelope>) -> Msg {
    let mut by_shard: BTreeMap<u8, Vec<Envelope>> = BTreeMap::new();
    for e in events {
        let s = harness_protocol::store::event_shard(e.authority, e.agent_id.as_deref());
        by_shard.entry(s).or_default().push(e);
    }
    Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (s, EventsPage { events, next_after })
        })
        .collect()))
}

/// The run screen of `n` agents, each with a session, a turn and a summary: the agents of the draw test of `tui_w2.rs`.
fn dashboard(n: u32) -> App {
    let mut ev = vec![env(
        0,
        EventType::RunCreated,
        None,
        json!({"target": {"mode": "s3-only"}}),
    )];
    let mut k = 1;
    for i in 0..n {
        let a = format!("A{i:04}");
        let model = if i % 2 == 0 {
            "us.anthropic.claude-sonnet-5"
        } else {
            "qwen.qwen3-coder-480b-a35b-v1:0"
        };
        ev.push(env(
            k,
            EventType::SessionStarted,
            None,
            json!({"agentId": a, "engine": "cline", "modelId": model}),
        ));
        ev.push(env(
            k + 1,
            EventType::TurnStarted,
            Some(&a),
            json!({"turn": 1}),
        ));
        ev.push(env(
            k + 2,
            EventType::ToolSummary,
            Some(&a),
            json!({"toolCallId": format!("call-{i}"), "title": format!("editing src/module_{i}.py"), "kind": "edit", "status": "pending"}),
        ));
        k += 3;
    }
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.open_run(RUN);
    app.update(pages(ev));
    app
}

/// One draw of the run screen at `w`x`h`, counted: what the drawing thread allocated, and how many agent rows and cards it made.
/// The terminal is made before the count starts, so the count holds the draw alone.
fn counted_draw(app: &App, w: u16, h: u16) -> (AllocationInfo, u64, u64) {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    let (rows, blocks) = (app.agent_rows_made(), app.card_blocks_made());
    let info = measure(|| {
        terminal.draw(|f| app.draw(f)).unwrap();
    });
    (
        info,
        app.agent_rows_made() - rows,
        app.card_blocks_made() - blocks,
    )
}

/// The limits a kind of draw missed, a line each.
fn missed(kind: &str, info: AllocationInfo, allocations: u64, bytes: u64) -> Vec<String> {
    let mut lines = Vec::new();
    if info.count_total > allocations {
        lines.push(format!(
            "ALLOCATIONS: a {kind} of 5,000 agents at 80x24 made {} allocations and the limit is {allocations}",
            info.count_total
        ));
    }
    if info.bytes_total > bytes {
        lines.push(format!(
            "BYTES: a {kind} of 5,000 agents at 80x24 allocated {} bytes and the limit is {bytes}",
            info.bytes_total
        ));
    }
    lines
}

#[test]
fn i972_a_draw_of_five_thousand_agents_allocates_within_its_limits() {
    let app = dashboard(5000);
    // A draw at another layout first: the whole draw at 80x24 after it makes every row again, and what a process does once on its
    // first draw is not part of the count.
    counted_draw(&app, 120, 40);
    let (whole, rows, blocks) = counted_draw(&app, 80, 24);
    // TRIGGER PRESENT: the counted draw made every row and exactly one card into a block.
    assert_eq!(
        (rows, blocks),
        (AGENTS, 1),
        "the draw at 80x24 after another layout did not make every row and exactly one block"
    );
    // The unchanged screen: no row and no card is made again. The largest of ten draws is held.
    let mut again = AllocationInfo::default();
    for _ in 0..10 {
        let (info, rows, blocks) = counted_draw(&app, 80, 24);
        assert_eq!(
            (rows, blocks),
            (0, 0),
            "a draw of the screen that did not change made rows or cards again"
        );
        again.count_total = again.count_total.max(info.count_total);
        again.bytes_total = again.bytes_total.max(info.bytes_total);
    }
    eprintln!(
        "DRAW-ALLOCATIONS 5,000 agents at 80x24: a whole draw {} allocations and {} bytes (limits {WHOLE_DRAW_ALLOCATIONS} and {WHOLE_DRAW_BYTES}), a draw of the unchanged screen {} allocations and {} bytes (limits {UNCHANGED_DRAW_ALLOCATIONS} and {UNCHANGED_DRAW_BYTES})",
        whole.count_total, whole.bytes_total, again.count_total, again.bytes_total
    );
    let mut lines = missed(
        "whole draw",
        whole,
        WHOLE_DRAW_ALLOCATIONS,
        WHOLE_DRAW_BYTES,
    );
    lines.extend(missed(
        "draw of the unchanged screen",
        again,
        UNCHANGED_DRAW_ALLOCATIONS,
        UNCHANGED_DRAW_BYTES,
    ));
    assert!(lines.is_empty(), "{}", lines.join("\n"));
}
