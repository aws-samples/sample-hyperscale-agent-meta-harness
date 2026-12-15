//! Issue 1369: memory that hovers just under the floor of the memory guard gave one notice per read under it, 32 kept in the run view,
//! the oldest dropped without a count. The run view now folds a notice at which nothing was ended into the one before it when that one
//! said the same (the same engine sentence, nothing ended): one entry with a count, its first and last time and the lowest MiB left,
//! from the `memoryGuard` member the worker already sends. An end is never folded. What the view drops past its newest
//! `MAX_MEMORY_NOTICES` is counted (`RunView::memory_notices_dropped`). No wire type changes.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{MAX_MEMORY_NOTICES, MEMORY_GUARD};
use ham_core::state::{RunState, RunView};
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";

fn held(left_mib: u64) -> Vec<String> {
    vec![
        format!("The session machine is running out of memory and has {left_mib} MiB left."),
        "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.".to_string(),
        format!("`ham pull {RUN} --snapshot` downloads the latest copy."),
    ]
}

fn ended(n: u32) -> Vec<String> {
    vec![
        "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left.".to_string(),
        format!("The command starts with `bash -c cargo test`, held 3120 MiB and is end number {n} in this session."),
    ]
}

fn event(seq: u32, what: &str, left_mib: u64, lines: &[String]) -> Envelope {
    let value = json!({
        "turn": 1, "kind": "notify", "reason": MEMORY_GUARD, "outageMinutes": null, "detail": lines.join(" "),
        "memoryGuard": {"what": what, "leftMib": left_mib, "floorMib": 1024, "lines": lines}
    });
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{seq:06}"), "runId": RUN, "agentId": "direct", "seq": seq,
        "ts": format!("2026-12-01T08:{:02}:{:02}Z", seq / 60, seq % 60), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

fn view_of(events: &[Envelope]) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e.clone());
    }
    s.view()
}

#[test]
fn i1369_notices_of_memory_hovering_under_the_floor_fold_into_one_entry_with_a_count() {
    // 32 crossings of the floor between 680 and 1,022 MiB left, each a notice at which nothing was ended.
    let mibs: Vec<u64> = (0..32).map(|i| 680 + (i * 11) % 343).collect();
    let events: Vec<Envelope> = mibs
        .iter()
        .enumerate()
        .map(|(i, m)| event(u32::try_from(i).unwrap() + 1, "not_ended", *m, &held(*m)))
        .collect();
    let v = view_of(&events);
    assert_eq!(
        v.memory_notices.len(),
        1,
        "TRIGGER PRESENT: one notice per crossing: {}",
        v.memory_notices.len()
    );
    let n = &v.memory_notices[0];
    assert_eq!(n.count, 32);
    assert_eq!(n.ts, "2026-12-01T08:00:01Z", "the first time");
    assert_eq!(n.last_ts, "2026-12-01T08:00:32Z", "the last time");
    assert_eq!(n.lowest_mib, Some(*mibs.iter().min().unwrap()));
    assert_eq!(n.lines, held(mibs[0]), "the sentences of the first notice");
    assert_eq!(v.memory_notices_dropped, 0);
}

#[test]
fn i1369_an_end_is_never_folded_and_starts_a_new_entry() {
    let v = view_of(&[
        event(1, "not_ended", 900, &held(900)),
        event(2, "not_ended", 800, &held(800)),
        event(3, "ended", 812, &ended(1)),
        event(4, "ended", 700, &ended(2)),
        event(5, "not_ended", 950, &held(950)),
    ]);
    let counts: Vec<u32> = v.memory_notices.iter().map(|n| n.count).collect();
    assert_eq!(counts, [2, 1, 1, 1], "{:?}", v.memory_notices);
    assert_eq!(v.memory_notices[1].lines, ended(1));
    assert_eq!(v.memory_notices[2].lines, ended(2));
    assert_eq!(v.memory_notices[0].lowest_mib, Some(800));
}

#[test]
fn i1369_the_run_view_counts_the_memory_notices_it_dropped() {
    // Ends are never folded: 40 of them keep the newest 32 and count the 8 dropped.
    let events: Vec<Envelope> = (1..=40)
        .map(|i| event(i, "ended", 700, &ended(i)))
        .collect();
    let v = view_of(&events);
    assert_eq!(v.memory_notices.len(), MAX_MEMORY_NOTICES);
    assert_eq!(
        v.memory_notices_dropped, 8,
        "TRIGGER PRESENT: the oldest were dropped without a count"
    );
    assert_eq!(v.memory_notices[0].lines, ended(9));
}

/// The sentences a worker of issue 1356 sends for a crossing at which nothing was ended (`not_ended_seen_lines`): the figures of the
/// machine, the engine, the worker and the processes left to process 1 change at every read, the holder and the conclusion do not.
fn seen_held(left_mib: u64, engine_mib: u64, anon_mib: u64) -> Vec<String> {
    vec![
        format!("The session machine is running out of memory and has {left_mib} MiB left."),
        format!("Of 8000 MiB, Cline holds {engine_mib} MiB, its largest command (pid 211) 9 MiB and the worker 40 MiB."),
        "No process that an earlier command left to process 1 holds memory.".to_string(),
        format!("Shared memory (Shmem) holds 100 MiB and process memory (AnonPages) {anon_mib} MiB."),
        "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.".to_string(),
        format!("`ham pull {RUN} --snapshot` downloads the latest copy."),
    ]
}

fn seen_event(seq: u32, holder: &str, left_mib: u64, lines: &[String]) -> Envelope {
    let mut e = event(seq, "not_ended", left_mib, lines);
    if let harness_protocol::envelope::Payload::Inline { value } = &mut e.payload {
        value["memoryGuard"]["holder"] = json!(holder);
    }
    e
}

#[test]
fn i1369_notices_whose_figures_change_at_every_read_still_fold_by_their_holder() {
    let events: Vec<Envelope> = (1..=20u32)
        .map(|i| {
            let left = 680 + u64::from(i) * 17;
            seen_event(
                i,
                "engine",
                left,
                &seen_held(left, 300 + u64::from(i), 6000 + u64::from(i) * 3),
            )
        })
        .collect();
    let v = view_of(&events);
    assert_eq!(
        v.memory_notices.len(),
        1,
        "TRIGGER PRESENT: the changing figures of the worker's sentences keep every crossing apart: {}",
        v.memory_notices.len()
    );
    assert_eq!(v.memory_notices[0].count, 20);
    assert_eq!(v.memory_notices[0].lowest_mib, Some(697));
    // Another holder is another judgement: it starts its own entry.
    let v = view_of(&[
        seen_event(1, "engine", 900, &seen_held(900, 300, 6000)),
        seen_event(2, "worker", 880, &seen_held(880, 300, 6000)),
    ]);
    assert_eq!(v.memory_notices.len(), 2, "{:?}", v.memory_notices);
}

/// The sentences a worker of issue 1356 sends for a crossing whose holder is shared memory (`not_ended_seen_lines` with `Holder::Shmem`): the
/// conclusion, then one sentence for each memory-backed folder with its MiB, then the pull line. The folder's MiB changes at every read.
fn shmem_held(left_mib: u64, folder_mib: u64, conclusion: &str) -> Vec<String> {
    let mut lines = seen_held(left_mib, 300, 6000);
    lines[4] = conclusion.to_string();
    lines.insert(
        5,
        format!("The memory-backed folder `/dev/shm` holds {folder_mib} MiB."),
    );
    lines
}

const SHMEM_HELD: &str = "Shared memory holds the most and ending a process frees none of it, so the harness ended nothing.";

#[test]
fn i1369_shared_memory_notices_whose_folder_mib_changes_fold_by_their_conclusion() {
    let v = view_of(&[
        seen_event(1, "shmem", 900, &shmem_held(900, 2100, SHMEM_HELD)),
        seen_event(2, "shmem", 880, &shmem_held(880, 2140, SHMEM_HELD)),
    ]);
    assert_eq!(
        v.memory_notices.len(),
        1,
        "TRIGGER PRESENT: the folder sentence's MiB keeps the crossings of a shared-memory holder apart: {:?}",
        v.memory_notices
    );
    assert_eq!(v.memory_notices[0].count, 2);
    assert_eq!(v.memory_notices[0].lowest_mib, Some(880));
    // Another conclusion is another judgement: it does not fold into the entry, even with the same holder and folder sentence.
    let v = view_of(&[
        seen_event(1, "shmem", 900, &shmem_held(900, 2100, SHMEM_HELD)),
        seen_event(
            2,
            "shmem",
            880,
            &shmem_held(
                880,
                2100,
                "Another conclusion of the look, so the harness ended nothing.",
            ),
        ),
    ]);
    assert_eq!(v.memory_notices.len(), 2, "{:?}", v.memory_notices);
}

#[test]
fn i1369_the_dropped_count_counts_the_notices_a_dropped_entry_stood_for() {
    // Three crossings fold into the oldest entry; 32 ends after it push that entry out of the view.
    let mut events = vec![
        event(1, "not_ended", 900, &held(900)),
        event(2, "not_ended", 800, &held(800)),
        event(3, "not_ended", 850, &held(850)),
    ];
    events.extend((4..=35).map(|i| event(i, "ended", 700, &ended(i))));
    let v = view_of(&events);
    assert_eq!(v.memory_notices.len(), MAX_MEMORY_NOTICES);
    assert_eq!(
        v.memory_notices_dropped, 3,
        "TRIGGER PRESENT: the count is of entries, and the dropped entry stood for 3 notices"
    );
}
