//! Issue 1354: the client side of a run's check hold (protocol 1.90.0).
//!
//! * `run.check_wait_minutes` (0 off, or 1 to `MAX_INPUT_WAIT_MINUTES`, unset by default) and `--check-wait <minutes>` (the flag wins) send
//!   `checkWaitS` in seconds only when above 0; unset sends no member, so the request is byte for byte the one an older client sends.
//! * The notices of the two `turn.progress` kinds `check-wait` and `check-result`, one plain line each, and the summary's line.
//! * The status line of a delivered message that was taken as a check result and went to no turn.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, MAX_INPUT_WAIT_MINUTES, parse};
use ham_core::config::{Config, parse_config};
use ham_core::notice::{NoticeKind, notice_of};
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Key, Kind};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use harness_protocol::messages::{MessageMode, MessageState, MessageView};
use serde_json::{Value, json};

const PROMPT: &str = "Add the parser with tests";
const KEY: &str = "run.check_wait_minutes";
const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const HEAD: &str = "3b1f0c9d2e4a6b8c0d1e2f3a4b5c6d7e8f901234";

fn parse_start(extra: &[&str]) -> Result<Command, String> {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    parse(&words).map(|i| i.command).map_err(|e| e.to_string())
}

fn request(cfg: &Config, extra: &[&str]) -> Value {
    let Command::StartDirect(a) = parse_start(extra).unwrap() else {
        panic!("{extra:?} is not a direct start");
    };
    let run = resolve_run_settings(cfg, &|_| None, &a, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

fn config(text: &str) -> Config {
    parse_config(text).expect("TRIGGER: the key run.check_wait_minutes is read")
}

fn progress(v: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01M5A2R7K3C9XJ4D8E6FQ0WT2A".into(),
        run_id: RUN.into(),
        task_id: None,
        agent_id: Some("direct".into()),
        seq: 7,
        ts: "2026-12-17T03:00:00Z".into(),
        event_type: EventType::TurnProgress,
        authority: Authority::Agent,
        payload: Payload::Inline { value: v },
    }
}

fn line(v: Value) -> String {
    notice_of(&progress(v)).expect("a notice").text
}

#[test]
fn i1354_the_key_sends_its_minutes_in_seconds_and_0_sends_nothing() {
    let cfg = config("configVersion = 1\n[run]\ncheck_wait_minutes = 120\n");
    assert_eq!(request(&cfg, &[])["checkWaitS"], 7_200);
    let off = config("configVersion = 1\n[run]\ncheck_wait_minutes = 0\n");
    assert!(request(&off, &[]).get("checkWaitS").is_none());
}

#[test]
fn i1354_the_flag_wins_over_the_key_and_0_turns_it_off() {
    let cfg = config("configVersion = 1\n[run]\ncheck_wait_minutes = 120\n");
    assert_eq!(request(&cfg, &["--check-wait", "30"])["checkWaitS"], 1_800);
    assert!(
        request(&cfg, &["--check-wait", "0"])
            .get("checkWaitS")
            .is_none()
    );
    assert_eq!(
        request(&Config::default(), &["--check-wait", "1"])["checkWaitS"],
        60
    );
}

/// Guard: unset sends no member, so the request is byte for byte the one an older client sends.
#[test]
fn i1354_unset_sends_no_member() {
    let body = request(&Config::default(), &[]);
    assert!(body.get("checkWaitS").is_none(), "{body}");
}

#[test]
fn i1354_the_flag_refuses_a_word_and_a_number_past_the_longest_run() {
    let past = (MAX_INPUT_WAIT_MINUTES + 1).to_string();
    for bad in [
        vec!["--check-wait", "soon"],
        vec!["--check-wait", past.as_str()],
        vec!["--check-wait"],
    ] {
        let e = parse_start(&bad).expect_err("TRIGGER: the flag is checked");
        assert!(e.contains("--check-wait"), "{bad:?}: {e}");
    }
    let twice = parse_start(&["--check-wait", "5", "--check-wait", "6"]).unwrap_err();
    assert!(twice.contains("given twice"), "{twice}");
    let text = format!("configVersion = 1\n[run]\ncheck_wait_minutes = {past}\n");
    let e = parse_config(&text)
        .expect_err("TRIGGER: the key is bounded")
        .to_string();
    assert!(e.contains(KEY), "{e}");
}

#[test]
fn i1354_the_settings_row_has_its_wire_member_flag_and_no_default() {
    let key = Key::lookup(KEY).expect("TRIGGER: the registry knows run.check_wait_minutes");
    let row = key.row();
    assert_eq!(row.file, ("run", "check_wait_minutes"));
    assert_eq!(
        row.kind,
        Kind::Minutes {
            max: MAX_INPUT_WAIT_MINUTES
        }
    );
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.wire, Some("checkWaitS"));
    assert_eq!(row.flag, "--check-wait <minutes>");
    for words in ["check result", "ham say", "--check-result", "--check-wait"] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
    assert_eq!(
        ham_core::config::KEYS
            .iter()
            .filter(|(k, _)| *k == KEY)
            .count(),
        1
    );
}

#[test]
fn i1354_the_origin_is_the_flag_then_the_file_and_the_flag_is_written_back() {
    let cfg = config("configVersion = 1\n[run]\ncheck_wait_minutes = 60\n");
    let origin = |extra: &[&str]| {
        let Command::StartDirect(a) = parse_start(extra).unwrap() else {
            panic!("a direct start");
        };
        resolve_run_settings(&cfg, &|_| None, &a, false)
            .unwrap()
            .origins()
            .iter()
            .find(|(k, _)| k.row().name == KEY)
            .map(|(_, o)| *o)
    };
    assert_eq!(origin(&["--check-wait", "20"]), Some(Origin::Flag));
    assert_eq!(origin(&[]), Some(Origin::File));
    let inv = parse(&[PROMPT, "--s3-only", "--direct", "--check-wait", "20"]).unwrap();
    let argv = inv.to_argv();
    assert!(
        argv.windows(2).any(|w| w == ["--check-wait", "20"]),
        "{argv:?}"
    );
    assert_eq!(
        parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
        inv
    );
}

// ---- the lines of `ham watch` ----------------------------------------------------------------------------------------------------

#[test]
fn i1354_the_hold_names_its_head_its_copy_and_what_to_do() {
    let text = line(
        json!({"turn": 1, "kind": "check-wait", "headSha": HEAD, "hold": 1, "copy": 4, "waitS": 7200,
        "until": "2026-12-17T05:00:00Z"}),
    );
    assert_eq!(
        text,
        format!(
            "Waiting up to 120 min for a check result on head 3b1f0c9d2e4a (copy 4): ham pull {RUN} --snapshot, then ham say {RUN} \"<text>\" --check-result <file>"
        ),
        "TRIGGER: the hold has its own line"
    );
    assert_eq!(
        notice_of(&progress(
            json!({"kind": "check-wait", "headSha": HEAD, "copy": 1, "waitS": 60})
        ))
        .unwrap()
        .kind,
        NoticeKind::Notify
    );
}

#[test]
fn i1354_each_result_reads_as_what_the_run_did_with_it() {
    let r = |taken: &str, outcome: &str, head: &str| {
        line(
            json!({"turn": 1, "kind": "check-result", "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "roundId": "R-17",
            "headSha": head, "outcome": outcome, "hold": 1, "taken": taken}),
        )
    };
    let other = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(
        r("released", "passed", HEAD),
        "Check result of round R-17 on 3b1f0c9d2e4a: passed; delivery goes ahead"
    );
    assert_eq!(
        r("returned-to-work", "failed", HEAD),
        "Check result of round R-17 on 3b1f0c9d2e4a: failed; back to work"
    );
    assert_eq!(
        r("stale", "passed", other),
        "Check result of round R-17 on 0123456789ab: passed, for head 0123456789ab, not the head the run waits on"
    );
    assert_eq!(
        r("feedback", "failed", other),
        "Check result of round R-17 on 0123456789ab: failed, sent to the engine as feedback"
    );
    // A pass while the run holds for no check (hold 0: no --check-wait, or before the first hold) waits on no head.
    assert_eq!(
        line(
            json!({"turn": 1, "kind": "check-result", "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "roundId": "R-17",
            "headSha": other, "outcome": "passed", "hold": 0, "taken": "stale"})
        ),
        "Check result of round R-17 on 0123456789ab: passed; the run holds for no check; nothing changes",
        "TRIGGER: a pass with no hold names a head the run waits on"
    );
    assert_eq!(
        line(
            json!({"turn": 1, "kind": "check-result", "headSha": HEAD, "hold": 2, "taken": "no-result", "waitS": 600})
        ),
        "No check result arrived within 10 min; the run delivers without one"
    );
}

#[test]
fn i1354_the_summary_line_names_the_head_and_the_round() {
    use harness_protocol::direct::{DirectCheck, DirectCheckState};
    let passed = DirectCheck {
        head_sha: HEAD.into(),
        state: DirectCheckState::Passed,
        round_id: Some("R-17".into()),
        message_id: Some("01M5A2R7K3C9XJ4D8E6F000001".into()),
        holds: 2,
        refused: None,
    };
    assert_eq!(
        ham_core::notice::check_summary_line(&passed),
        "Check result: passed on 3b1f0c9d2e4a (round R-17)"
    );
    let none = DirectCheck {
        head_sha: HEAD.into(),
        state: DirectCheckState::None,
        round_id: None,
        message_id: None,
        holds: 1,
        refused: None,
    };
    assert_eq!(
        ham_core::notice::check_summary_line(&none),
        "Check result: none for 3b1f0c9d2e4a"
    );
    let failed = DirectCheck {
        state: DirectCheckState::Failed,
        ..passed
    };
    assert_eq!(
        ham_core::notice::check_summary_line(&failed),
        "Check result: failed on 3b1f0c9d2e4a (round R-17)"
    );
}

// ---- the status line of a message ------------------------------------------------------------------------------------------------

fn taken() -> MessageView {
    serde_json::from_value(json!({"messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 3, "mode": "next", "state": "delivered",
        "text": "Round R-17 passed.", "epochNo": 1, "acceptedAt": "2026-12-17T03:00:00Z", "updatedAt": "2026-12-17T03:00:01Z",
        "check": {"roundId": "R-17", "headSha": HEAD, "outcome": "passed"}}))
    .unwrap()
}

#[test]
fn i1354_a_message_taken_as_a_check_result_says_so() {
    let m = taken();
    assert_eq!(
        ham_core::messages::status_line_for(None, &m, 1),
        "taken as the check result of round R-17",
        "TRIGGER: a taken check result has its own words"
    );
    // A failed result that went out as a prompt reads as any delivered message.
    let mut sent = taken();
    sent.delivered_turn = Some(4);
    assert_eq!(
        ham_core::messages::status_line_for(None, &sent, 1),
        "delivered in turn 4"
    );
    // A message with no check keeps its words.
    let mut plain = taken();
    plain.check = None;
    assert_eq!(
        ham_core::messages::status_line_for(None, &plain, 1),
        "delivered"
    );
    assert_eq!(
        (plain.state, plain.mode),
        (MessageState::Delivered, MessageMode::Next)
    );
}

// ---- the card's `Check` row, from `summary.check` of `evidence/direct.json` ----------------------------------------------------

#[test]
fn i1354_the_card_has_one_check_row_after_the_flow_row() {
    use ham_core::render::{CHECK_LABEL, FLOW_LABEL, FinalCard, final_card};
    use ham_core::state::RunState;
    assert_eq!(
        CHECK_LABEL.len(),
        FLOW_LABEL.len(),
        "TRIGGER: a fixed ten-character column"
    );
    let mut s = RunState::new(RUN);
    s.apply(Envelope {
        event_type: EventType::RunCompleted,
        authority: Authority::Harness,
        payload: Payload::Inline {
            value: json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done"}),
        },
        ..progress(json!({}))
    });
    let base = FinalCard {
        local_path: "/downloads/calc.zip".into(),
        flow: Some("quick".into()),
        ..FinalCard::default()
    };
    let without = final_card(&s.view(), &base);
    assert!(!without.contains("Check"), "{without}");
    let with = final_card(
        &s.view(),
        &FinalCard {
            check: Some("Check result: passed on 3b1f0c9d2e4a (round R-17)".into()),
            ..base.clone()
        },
    );
    assert_eq!(
        with.strip_suffix("\nCheck     Check result: passed on 3b1f0c9d2e4a (round R-17)"),
        Some(without.as_str()),
        "{with}"
    );
}

#[test]
fn i1354_the_check_is_read_from_the_summary_of_the_evidence_file() {
    use ham_core::head::{CHECK_POINTER, check_in_evidence};
    assert_eq!(CHECK_POINTER, "/summary/check");
    let v = json!({"summary": {"check": {"headSha": HEAD, "state": "none", "holds": 1}}});
    let c = check_in_evidence(&v).expect("TRIGGER: the summary's check");
    assert_eq!(
        ham_core::notice::check_summary_line(&c),
        "Check result: none for 3b1f0c9d2e4a"
    );
    // A summary without the member, a run of an older harness, or a member of another form gives nothing.
    for v in [
        json!({}),
        json!({"summary": {}}),
        json!({"summary": {"check": 3}}),
        json!({"summary": {"check": {"state": "passed"}}}),
        json!({"check": {"headSha": HEAD, "state": "none", "holds": 1}}),
    ] {
        assert!(check_in_evidence(&v).is_none(), "{v}");
    }
}
