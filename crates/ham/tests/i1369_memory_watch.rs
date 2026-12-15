//! Issue 1369 in `ham watch`: each `memoryNotices` entry of the JSON view carries its sentences once (`lines`; no `text` beside them),
//! with its `count`, its first and last time (`at`, `lastAt`) and the lowest MiB left (`lowestMib`) of a folded entry. The view says how
//! many memory notices it dropped (`memoryNoticesDropped`, only when there are any), and line mode says it once in a sentence.
#![allow(clippy::unwrap_used)]

use ham::watch::{LineMemo, view_json};
use ham_core::state::RunState;
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";

fn event(seq: u32, what: &str, left_mib: u64, lines: &[&str]) -> Envelope {
    let value = json!({
        "turn": 1, "kind": "notify", "reason": "memory_guard", "outageMinutes": null, "detail": lines.join(" "),
        "memoryGuard": {"what": what, "leftMib": left_mib, "floorMib": 1024, "lines": lines}
    });
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{seq:06}"), "runId": RUN, "agentId": "direct", "seq": seq,
        "ts": format!("2026-12-01T08:00:{:02}Z", seq % 60), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

const HELD: [&str; 2] = [
    "The session machine is running out of memory.",
    "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.",
];

#[test]
fn i1369_each_json_entry_carries_its_sentences_once_with_the_fold() {
    let mut s = RunState::new(RUN);
    s.apply(event(1, "not_ended", 900, &HELD));
    s.apply(event(2, "not_ended", 700, &HELD));
    let j = view_json(&s.view());
    assert_eq!(
        j["memoryNotices"],
        json!([{"at": "2026-12-01T08:00:01Z", "lastAt": "2026-12-01T08:00:02Z", "count": 2, "lowestMib": 700, "lines": HELD}]),
        "TRIGGER PRESENT: {}",
        j["memoryNotices"]
    );
    assert!(j.get("memoryNoticesDropped").is_none(), "{j}");
}

#[test]
fn i1369_the_json_view_and_line_mode_say_how_many_memory_notices_were_dropped() {
    let mut s = RunState::new(RUN);
    let texts: Vec<String> = (1..=35)
        .map(|i| format!("The harness ended command {i}."))
        .collect();
    for (i, t) in texts.iter().enumerate() {
        s.apply(event(
            u32::try_from(i).unwrap() + 1,
            "ended",
            700,
            &[t.as_str()],
        ));
    }
    let v = s.view();
    let j = view_json(&v);
    assert_eq!(j["memoryNoticesDropped"], 3, "TRIGGER PRESENT: {j}");
    let printed = LineMemo::new().lines(&v, 0);
    let said: Vec<&String> = printed
        .iter()
        .filter(|l| l.contains("memory notices"))
        .collect();
    assert_eq!(said.len(), 1, "{printed:?}");
    assert_eq!(
        said[0],
        "The run view keeps only the newest memory notices of this run; older ones are no longer in it."
    );
}

/// Issue 1369: the sentence about the dropped notices is printed once per watch, also when the view drops more after it was printed, and
/// `memoryNoticesDropped` counts the notices the dropped entries stood for, not the entries.
#[test]
fn i1369_the_dropped_sentence_is_printed_once_per_watch_and_the_member_counts_notices() {
    let mut s = RunState::new(RUN);
    // Two crossings fold into the oldest entry.
    s.apply(event(1, "not_ended", 900, &HELD));
    s.apply(event(2, "not_ended", 800, &HELD));
    let texts: Vec<String> = (3..=40)
        .map(|i| format!("The harness ended command {i}."))
        .collect();
    let mut memo = LineMemo::new();
    let mut said = 0;
    for (i, t) in texts.iter().enumerate() {
        s.apply(event(
            u32::try_from(i).unwrap() + 3,
            "ended",
            700,
            &[t.as_str()],
        ));
        said += memo
            .lines(&s.view(), 0)
            .iter()
            .filter(|l| l.contains("memory notices"))
            .count();
    }
    // 1 folded entry and 38 ends: 39 entries, of which the 7 oldest are dropped, the first standing for 2 notices.
    let j = view_json(&s.view());
    assert_eq!(
        j["memoryNoticesDropped"], 8,
        "TRIGGER PRESENT: the member counts entries: {j}"
    );
    assert_eq!(
        said, 1,
        "TRIGGER PRESENT: the sentence is printed again at every further drop"
    );
}
