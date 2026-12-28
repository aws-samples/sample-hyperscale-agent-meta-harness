//! Issue 616 (protocol 1.90.0): a user could not set the stop rule's command window for a run. The start request gains the optional top-level
//! `commandWindowS`, how far back the evidence that a command is running reaches: 0 judges each sample interval alone, else 5 to 86,400
//! seconds (the range of the stage's `AGENTD_GOAL_COMMAND_WINDOW_S`). Absent, every request is byte for byte the one of 1.89.0. It sits
//! beside `providerSilenceS`, not in the strict `goal` member, so a worker image of 1.89.0 reports it unread, and run-session's start of such a
//! run waits until the stage serves a worker that reads it (`refuse_unread_request`, tests `crates/run-session/tests/i616_command_window_waits.rs`).

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{MAX_COMMAND_WINDOW_S, MIN_COMMAND_WINDOW_S, command_window_s_ok};
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use serde_json::{Value, json};

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Run the slow suite and fix what fails", "target": {"mode": "s3-only"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

#[test]
fn i616_the_start_request_takes_command_window_s_and_writes_it_back() {
    for s in [0u32, 5, 3_600, 14_400, 86_400] {
        let r = start(json!({"commandWindowS": s}))
            .expect("TRIGGER: the start request takes commandWindowS");
        assert_eq!(r.command_window_s, Some(s));
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(back["commandWindowS"], json!(s), "{back}");
    }
}

#[test]
fn i616_a_request_without_the_member_is_byte_for_byte_the_request_before() {
    let plain = start(json!({})).unwrap();
    assert_eq!(plain.command_window_s, None);
    let bytes = serde_json::to_string(&plain).unwrap();
    assert!(!bytes.contains("commandWindowS"), "{bytes}");
    let again: StartDirectRunRequest = serde_json::from_str(&bytes).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
}

#[test]
fn i616_the_one_check_takes_0_and_5_to_86400() {
    assert_eq!((MIN_COMMAND_WINDOW_S, MAX_COMMAND_WINDOW_S), (5, 86_400));
    for good in [0u32, 5, 1_800, 14_400, 86_400] {
        assert!(command_window_s_ok(good), "{good}");
    }
    for bad in [1u32, 4, 86_401, u32::MAX] {
        assert!(!command_window_s_ok(bad), "{bad}");
    }
}

#[test]
fn i616_the_image_row_of_1_90_0_reads_the_member_and_the_row_of_1_89_0_does_not() {
    let stored = serde_json::to_value(start(json!({"commandWindowS": 600})).unwrap()).unwrap();
    assert_eq!(this_build().protocol, harness_protocol::PROTOCOL_VERSION);
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "the image of this build reads every member: {:?}",
        unread_request(&stored, this_build())
    );
    let older = row_of("1.89.0").unwrap();
    assert_eq!(
        unread_request(&stored, older)
            .iter()
            .filter(|m| m.contains("commandWindowS"))
            .count(),
        1,
        "an image of 1.89.0 reports the member unread: {:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i616_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    let member = &start["properties"]["commandWindowS"];
    assert_eq!(
        member["type"],
        json!(["integer", "null"]),
        "{}",
        start["properties"]
    );
    let text = member["description"].as_str().unwrap_or_default();
    assert!(
        text.contains("1.90.0")
            && text.contains("run.command_window_minutes")
            && text.contains("reports it unread"),
        "{text}"
    );
}

/// Issue 616, the review of the command window: the longest window a run may name is the longest a command may run under the stop rule
/// (`GOAL_COMMAND_GRACE_S.max`, 86,400 s): a window of four hours could end a real command that runs longer. 86,400 is taken, 86,401 is not.
#[test]
fn i616_the_longest_window_is_the_longest_command_grace_86400() {
    use harness_protocol::direct::GOAL_COMMAND_GRACE_S;
    assert_eq!(MAX_COMMAND_WINDOW_S, GOAL_COMMAND_GRACE_S.max);
    assert_eq!(MAX_COMMAND_WINDOW_S, 86_400);
    assert!(command_window_s_ok(86_400));
    assert!(!command_window_s_ok(86_401));
    let r = start(json!({"commandWindowS": 86_400})).unwrap();
    assert_eq!(r.command_window_s, Some(86_400));
}
