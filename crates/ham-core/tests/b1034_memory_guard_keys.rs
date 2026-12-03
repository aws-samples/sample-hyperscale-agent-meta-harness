//! The three client keys of the worker's memory guard. `run.memory_guard` is on by default; off, the start request
//! carries `memoryGuard.enabled: false`. `run.memory_guard_floor_mib` (128 to 2,048, default 1,024) and
//! `run.memory_guard_every_ms` (50 to 500, default 100) reach the request as `memoryGuard.floorMib` and
//! `memoryGuard.intervalMs` when they are not the default. A user who keeps the defaults sends the request an older client sends,
//! which a stage of an older release starts. A value outside its bounds is refused with a sentence, never moved to a bound.
#![allow(clippy::unwrap_used)]

use ham_core::chat::{ChatInputs, ChatModel, FinalMessage};
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::notice::{
    MAX_MEMORY_NOTICES, MEMORY_GUARD, MEMORY_GUARD_FALLBACK, NOTICE_MAX_CHARS, is_memory_notice,
    memory_lines, notice_of,
};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DEFAULT_MEMORY_GUARD_FLOOR_MIB, DEFAULT_MEMORY_GUARD_INTERVAL_MS, MAX_MEMORY_GUARD_FLOOR_MIB,
    MAX_MEMORY_GUARD_INTERVAL_MS, MIN_MEMORY_GUARD_FLOOR_MIB, MIN_MEMORY_GUARD_INTERVAL_MS,
    MemoryGuardOptions, check_memory_guard,
};
use harness_protocol::envelope::Envelope;

fn resolved(config: &str) -> ham_core::request::ResolvedRun {
    let Command::StartDirect(args) = parse(&["Add a health check", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

fn request(config: &str) -> StartDirectRunRequest {
    resolved(config).request(DirectInputs::default()).unwrap()
}

#[test]
fn b1034_the_registry_has_the_switch_on_by_default() {
    let key = Key::lookup("run.memory_guard").expect("the registry knows the key");
    assert_eq!(key, Key::RunMemoryGuard);
    let row = key.row();
    assert_eq!(row.file, ("run", "memory_guard"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.wire, Some("memoryGuard"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    assert_eq!(row.label, "Memory guard");
    for words in [
        "ends the engine's command that holds the most memory when less than the floor is left",
        "Off, the worker does not watch memory and a command that uses it up can stop the session.",
        "The guard does not protect a run when the engine itself holds the memory.",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn b1034_the_registry_has_the_floor_and_the_interval_with_the_protocols_bounds() {
    let floor = Key::lookup("run.memory_guard_floor_mib")
        .expect("the registry knows the key")
        .row();
    assert_eq!(floor.key, Key::RunMemoryGuardFloorMib);
    assert_eq!(floor.file, ("run", "memory_guard_floor_mib"));
    assert_eq!(
        floor.kind,
        Kind::Number {
            min: MIN_MEMORY_GUARD_FLOOR_MIB,
            max: MAX_MEMORY_GUARD_FLOOR_MIB,
            unit: "MiB"
        }
    );
    assert_eq!(floor.kind.type_text(), "whole MiB, 128 to 2048");
    assert_eq!(
        floor.default,
        DefaultValue::Number(DEFAULT_MEMORY_GUARD_FLOOR_MIB)
    );
    assert_eq!(floor.default_text, "1024 MiB");
    assert_eq!(
        (floor.wire, floor.group, floor.label),
        (Some("memoryGuard"), Group::Limits, "Memory floor")
    );
    assert!(
        floor.help.contains("below which the guard ends a command"),
        "{}",
        floor.help
    );

    let interval = Key::lookup("run.memory_guard_every_ms")
        .expect("the registry knows the key")
        .row();
    assert_eq!(interval.key, Key::RunMemoryGuardEveryMs);
    assert_eq!(interval.file, ("run", "memory_guard_every_ms"));
    assert_eq!(
        interval.kind,
        Kind::Number {
            min: MIN_MEMORY_GUARD_INTERVAL_MS,
            max: MAX_MEMORY_GUARD_INTERVAL_MS,
            unit: "ms"
        }
    );
    assert_eq!(interval.kind.type_text(), "whole ms, 50 to 500");
    assert_eq!(
        interval.default,
        DefaultValue::Number(DEFAULT_MEMORY_GUARD_INTERVAL_MS)
    );
    assert_eq!(interval.default_text, "100 ms");
    assert_eq!(
        (interval.wire, interval.group, interval.label),
        (Some("memoryGuard"), Group::Limits, "Memory interval")
    );
    assert!(
        interval
            .help
            .contains("between two reads of the available memory"),
        "{}",
        interval.help
    );
}

#[test]
fn b1034_the_defaults_and_on_send_the_request_an_older_client_sends() {
    let plain = serde_json::to_vec(&request("configVersion = 1\n")).unwrap();
    for config in [
        "configVersion = 1\n[run]\nmemory_guard = true\n",
        "configVersion = 1\n[run]\nmemory_guard_floor_mib = 1024\n",
        "configVersion = 1\n[run]\nmemory_guard_every_ms = 100\n",
        "configVersion = 1\n[run]\nmemory_guard = true\nmemory_guard_floor_mib = 1024\nmemory_guard_every_ms = 100\n",
    ] {
        let r = request(config);
        assert_eq!(r.memory_guard, None, "{config:?}");
        assert_eq!(serde_json::to_vec(&r).unwrap(), plain, "{config:?}");
    }
    assert!(!String::from_utf8(plain).unwrap().contains("memoryGuard"));
}

#[test]
fn b1034_what_the_user_set_reaches_the_request_as_the_member() {
    let off = request("configVersion = 1\n[run]\nmemory_guard = false\n");
    assert_eq!(
        off.memory_guard,
        Some(MemoryGuardOptions {
            enabled: Some(false),
            floor_mib: None,
            interval_ms: None
        })
    );
    assert_eq!(
        serde_json::to_value(&off).unwrap()["memoryGuard"],
        serde_json::json!({"enabled": false})
    );

    let numbers = request(
        "configVersion = 1\n[run]\nmemory_guard_floor_mib = 512\nmemory_guard_every_ms = 250\n",
    );
    assert_eq!(
        serde_json::to_value(&numbers).unwrap()["memoryGuard"],
        serde_json::json!({"floorMib": 512, "intervalMs": 250})
    );
    // One number at its default beside one that is not: only the one the user moved is carried.
    let one = request(
        "configVersion = 1\n[run]\nmemory_guard_floor_mib = 1024\nmemory_guard_every_ms = 50\n",
    );
    assert_eq!(
        serde_json::to_value(&one).unwrap()["memoryGuard"],
        serde_json::json!({"intervalMs": 50})
    );
    // Every member the client sends passes the one check the stage and the worker make again.
    for r in [&off, &numbers, &one] {
        assert_eq!(check_memory_guard(&r.memory_guard.unwrap()), Ok(()));
    }
    // The bounds themselves are values a user may set.
    for (floor, interval) in [(128, 50), (2_048, 500)] {
        let r = request(&format!(
            "configVersion = 1\n[run]\nmemory_guard_floor_mib = {floor}\nmemory_guard_every_ms = {interval}\n"
        ));
        assert_eq!(
            r.memory_guard,
            Some(MemoryGuardOptions {
                enabled: None,
                floor_mib: Some(floor),
                interval_ms: Some(interval)
            })
        );
    }
}

#[test]
fn b1034_a_value_outside_its_bounds_is_refused_by_the_file_reader_with_a_sentence() {
    for (line, words) in [
        (
            "memory_guard_floor_mib = 127",
            "a whole number of MiB from 128 to 2048",
        ),
        (
            "memory_guard_floor_mib = 2049",
            "a whole number of MiB from 128 to 2048",
        ),
        (
            "memory_guard_floor_mib = 0",
            "a whole number of MiB from 128 to 2048",
        ),
        (
            "memory_guard_every_ms = 49",
            "a whole number of ms from 50 to 500",
        ),
        (
            "memory_guard_every_ms = 501",
            "a whole number of ms from 50 to 500",
        ),
        (
            "memory_guard_every_ms = \"fast\"",
            "a whole number of ms from 50 to 500",
        ),
        ("memory_guard = \"sometimes\"", "memory_guard"),
    ] {
        let config = format!("configVersion = 1\n[run]\n{line}\n");
        let e = parse_config(&config).expect_err(&config);
        let text = e.to_string();
        assert!(text.contains(words), "{line}: {text}");
    }
}

#[test]
fn b1034_the_origin_of_each_key_is_the_file_when_the_file_sets_it() {
    let r =
        resolved("configVersion = 1\n[run]\nmemory_guard = false\nmemory_guard_every_ms = 200\n");
    assert_eq!(r.origin(Key::RunMemoryGuard), Some(Origin::File));
    assert_eq!(r.origin(Key::RunMemoryGuardEveryMs), Some(Origin::File));
    assert_eq!(r.origin(Key::RunMemoryGuardFloorMib), Some(Origin::Default));
}

// ---- the notice ----

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const ENDED: [&str; 4] = [
    "The harness ended a command of Cline because the session machine was running out of memory, with 812 MiB left.",
    "The command starts with `bash -c cargo test --workspace`, held 3120 MiB and is end number 1 of this kind in this session.",
    "The guard changed no file of the work and the copies of the work go on.",
    "`ham pull 01M4ZHFBV5SDX7J92E6YRH4QTW --snapshot` downloads the latest copy.",
];
const HELD: [&str; 3] = [
    "The session machine is running out of memory and has 640 MiB left.",
    "No command of Cline holds more memory than Cline itself, so the harness ended nothing and does not protect a run from this case.",
    "`ham pull 01M4ZHFBV5SDX7J92E6YRH4QTW --snapshot` downloads the latest copy.",
];

/// A notice of the worker with the reason `reason`: the sentences as one paragraph in `detail`, and one by one in the member when
/// `lines` says so (the event of the memory guard).
fn notify(n: u32, reason: &str, sentences: &[&str], lines: bool) -> Envelope {
    let mut value = serde_json::json!({
        "turn": 1, "kind": "notify", "reason": reason, "outageMinutes": null, "detail": sentences.join(" ")
    });
    if sentences.is_empty() {
        value["detail"] = serde_json::Value::Null;
    }
    if lines {
        value["memoryGuard"] = serde_json::json!({"what": "ended", "lines": sentences});
    }
    serde_json::from_value(serde_json::json!({
        "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-11-21T08:{:02}:08Z", n % 60), "type": "turn.progress", "authority": "agent",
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
fn b1034_the_notice_of_the_guard_is_its_first_sentence_and_every_sentence_is_a_line_of_its_own() {
    assert_eq!(MEMORY_GUARD, "memory_guard");
    let e = notify(4, MEMORY_GUARD, &ENDED, true);
    assert!(is_memory_notice(&e));
    assert_eq!(
        notice_of(&e).unwrap().text,
        ENDED[0],
        "the worker's first sentence, whole, with no reason word in front of it"
    );
    // No sentence is cut: the paragraph has more characters than one notice line, each sentence fits one.
    assert!(ENDED.join(" ").chars().count() > NOTICE_MAX_CHARS);
    assert_eq!(memory_lines(&e), Some(ENDED.map(str::to_string).to_vec()));
    for line in memory_lines(&e).unwrap() {
        assert!(
            line.chars().count() <= NOTICE_MAX_CHARS && !line.ends_with('\u{2026}'),
            "{line}"
        );
    }
    // An event of a worker that sends the paragraph alone reads as one line, cut like every notice.
    let alone = notify(4, MEMORY_GUARD, &ENDED, false);
    let text = notice_of(&alone).unwrap().text;
    assert!(
        text.starts_with(ENDED[0]) && text.ends_with('\u{2026}'),
        "{text}"
    );
    assert_eq!(memory_lines(&alone), Some(vec![text]));
    // An event without a sentence reads as the client's own.
    assert_eq!(
        notice_of(&notify(4, MEMORY_GUARD, &[], false))
            .unwrap()
            .text,
        MEMORY_GUARD_FALLBACK
    );
    assert_eq!(
        notice_of(&notify(4, MEMORY_GUARD, &["  "], true))
            .unwrap()
            .text,
        MEMORY_GUARD_FALLBACK
    );
    // Another reason is no notice of the guard, whatever member it carries.
    let other = notify(4, "disk_low", &ENDED, true);
    assert!(!is_memory_notice(&other));
    assert_eq!(memory_lines(&other), None);
    // A line of the member is made terminal safe like every notice line.
    let hostile = notify(
        4,
        MEMORY_GUARD,
        &["The command starts with `\u{1b}[31mred\u{1b}[0m`."],
        true,
    );
    let lines = memory_lines(&hostile).unwrap();
    assert!(!lines[0].contains('\u{1b}'), "{:?}", lines[0]);
}

#[test]
fn b1034_the_run_view_keeps_the_notices_of_the_guard_apart_in_event_order() {
    let v = view_of(&[
        notify(1, MEMORY_GUARD, &ENDED, true),
        notify(
            2,
            "disk_low",
            &["The session's root volume is running low."],
            false,
        ),
        notify(3, MEMORY_GUARD, &HELD, true),
    ]);
    assert_eq!(v.memory_notices.len(), 2);
    assert_eq!(v.memory_notices[0].lines, ENDED);
    assert_eq!(v.memory_notices[1].lines, HELD);
    assert_eq!(
        v.disk_notices.len(),
        1,
        "the notice of the disks stays where it was"
    );
    // The newest ones are kept.
    let many: Vec<Envelope> = (1..=MAX_MEMORY_NOTICES as u32 + 5)
        .map(|n| notify(n, MEMORY_GUARD, &[&format!("end {n}.")], true))
        .collect();
    let v = view_of(&many);
    assert_eq!(v.memory_notices.len(), MAX_MEMORY_NOTICES);
    assert_eq!(v.memory_notices[0].lines, ["end 6."]);
    assert_eq!(
        v.memory_notices.last().unwrap().lines,
        [format!("end {}.", MAX_MEMORY_NOTICES + 5)]
    );
    assert!(view_of(&[]).memory_notices.is_empty());
}

#[test]
fn b1034_the_conversation_shows_every_sentence_of_the_guard_on_a_line_of_its_own() {
    let mut s = RunState::new(RUN);
    s.apply(notify(4, MEMORY_GUARD, &ENDED, true));
    let chat = ChatModel::from_progress_feed(
        &s,
        &ChatInputs {
            prompt: Some("Run the whole test suite"),
            final_message: FinalMessage::Text("Done."),
            zip_path: None,
        },
    );
    let shown: Vec<String> = chat
        .blocks
        .iter()
        .map(|b| b.body.clone())
        .filter(|t| ENDED.contains(&t.as_str()))
        .collect();
    assert_eq!(
        shown, ENDED,
        "the four sentences in the worker's order, each a block of its own, none of them cut"
    );
}
