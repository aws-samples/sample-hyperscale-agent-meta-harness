//! In `ham watch`: line mode prints what a run says about the memory of its session machine (a command of the engine that
//! the memory guard ended, a crossing at which it ended nothing, a guard that is off), once for each notice, in the worker's own
//! sentences and each sentence on a line of its own, so that no sentence and no command is cut. The JSON view carries the same
//! notices as `memoryNotices`, each with its sentences once (`lines`, issue 1369).
#![allow(clippy::unwrap_used)]

use ham::watch::{LineMemo, view_json};
use ham_core::notice::NOTICE_MAX_CHARS;
use ham_core::state::RunState;
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const ENDED: [&str; 4] = [
    "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left.",
    "The command starts with `bash -c cargo test --workspace`, held 3120 MiB and is end number 1 in this session.",
    "The guard changed no file of the work and the copies of the work go on.",
    "`ham pull 01M4ZHFBV5SDX7J92E6YRH4QTW --snapshot` downloads the latest copy.",
];
const HELD: [&str; 3] = [
    "The session machine is running out of memory and has 640 MiB left.",
    "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.",
    "`ham pull 01M4ZHFBV5SDX7J92E6YRH4QTW --snapshot` downloads the latest copy.",
];
const OFF: [&str; 2] = [
    "The memory guard is off for this session because the worker could not read how much memory the session machine has left.",
    "The session goes on.",
];

/// The worker's event of the memory guard: the sentences as one paragraph and one by one.
fn guard(n: u32, sentences: &[&str]) -> Envelope {
    notify(n, "memory_guard", &sentences.join(" "), Some(sentences))
}

fn notify(n: u32, reason: &str, detail: &str, lines: Option<&[&str]>) -> Envelope {
    let mut value = json!({"turn": 1, "kind": "notify", "reason": reason, "outageMinutes": null, "detail": detail});
    if let Some(lines) = lines {
        value["memoryGuard"] = json!({"what": "ended", "lines": lines});
    }
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-11-21T08:00:{:02}Z", n), "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

fn low_session() -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(guard(4, &ENDED));
    s.apply(guard(5, &HELD));
    s
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| (*l).to_string()).collect()
}

#[test]
fn b1034_line_mode_prints_each_notice_of_the_guard_once_with_every_sentence_whole() {
    let mut s = low_session();
    let mut memo = LineMemo::new();
    let printed = memo.lines(&s.view(), 0);
    assert_eq!(printed, [owned(&ENDED), owned(&HELD)].concat());
    // The paragraph of an end has more characters than one notice line: printed as lines, nothing of it is cut.
    assert!(ENDED.join(" ").chars().count() > NOTICE_MAX_CHARS);
    assert!(
        printed.iter().all(|l| !l.ends_with('\u{2026}')),
        "{printed:?}"
    );
    assert!(
        printed.contains(
            &"`ham pull 01M4ZHFBV5SDX7J92E6YRH4QTW --snapshot` downloads the latest copy."
                .to_string()
        ),
        "the command for the latest copy is printed whole"
    );
    assert!(
        memo.lines(&s.view(), 1).is_empty(),
        "the same view again prints nothing"
    );
    // A later end is a new event: its lines are printed, and nothing older.
    let mut second = owned(&ENDED);
    second[1] = second[1].replace("end number 1", "end number 2");
    let second_refs: Vec<&str> = second.iter().map(String::as_str).collect();
    s.apply(guard(40, &second_refs));
    assert_eq!(memo.lines(&s.view(), 2), second);
    assert!(memo.lines(&s.view(), 3).is_empty());
    // A watch that starts later is told each notice the view holds, once.
    let mut late = LineMemo::new();
    assert_eq!(late.lines(&s.view(), 0).len(), 4 + 3 + 4);
    assert!(late.lines(&s.view(), 1).is_empty());
    // A guard that is off for its session says so in the same way.
    let mut off = RunState::new(RUN);
    off.apply(guard(4, &OFF));
    assert_eq!(LineMemo::new().lines(&off.view(), 0), owned(&OFF));
    // An event of a worker that sends its paragraph alone is printed as the one line of its notice.
    let mut alone = RunState::new(RUN);
    alone.apply(notify(4, "memory_guard", ENDED[0], None));
    assert_eq!(
        LineMemo::new().lines(&alone.view(), 0),
        vec![ENDED[0].to_string()]
    );
    // A run that said nothing about its memory prints nothing for it.
    assert!(
        LineMemo::new()
            .lines(&RunState::new(RUN).view(), 0)
            .is_empty()
    );
}

#[test]
fn b1034_the_json_view_carries_the_notices_of_the_guard_and_only_a_view_that_has_them() {
    let with = view_json(&low_session().view());
    assert_eq!(
        with["memoryNotices"],
        json!([
            // Issue 1369: each entry carries its sentences once, as `lines`.
            {"at": "2026-11-21T08:00:04Z", "lines": ENDED},
            {"at": "2026-11-21T08:00:05Z", "lines": HELD},
        ])
    );
    assert!(
        with.get("diskNotices").is_none(),
        "they are no notices of the disks"
    );
    // A run with a notice of another kind: no member.
    let mut other = RunState::new(RUN);
    other.apply(notify(
        4,
        "disk_low",
        "The session's root volume is running low.",
        None,
    ));
    let without = view_json(&other.view());
    assert!(without.get("memoryNotices").is_none(), "{without}");
    assert!(
        view_json(&RunState::new(RUN).view())
            .get("memoryNotices")
            .is_none()
    );
}
