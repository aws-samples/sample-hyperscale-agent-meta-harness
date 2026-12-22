//! Issue 1286: a run whose last session sent no record of the files it saved at its end is `stalled` with the reason code `no_end_record`.
//! It never reads `delivered`: the run list, the status line and the card say its last saved copy is the work, and the terminal app's phase
//! cell says `no record`. The `--json` views keep the phase word, with `statusReason` naming the code. Every other code reads as before.
#![allow(clippy::unwrap_used)]

use ham_core::render::{
    FinalCard, final_card, final_card_shown, phase_listed_for, phase_shown_for, status_line,
};
use ham_core::state::{RunState, RunView};
use harness_protocol::direct::banned_claim_word;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use serde_json::{Value, json};

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000T8";
const NO_RECORD: &str = "no_end_record: the session sent no record of the files it saved at its end, so the run delivers its last saved copy";
/// The words of the run list, the status line and the card in place of `delivered`.
const LISTED: &str = "no end record; work so far in the zip and ham pull --snapshot";
/// The word of the terminal app's phase cell.
const SHOWN: &str = "no record";
const PROVIDER: &str = "provider_error: the model provider stopped the run before Cline finished";

const STALLED: Option<GoalStatus> = Some(GoalStatus::Stalled);
const DELIVERING: Option<GoalPhase> = Some(GoalPhase::Delivering);

fn harness(n: u8, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-09T23:08:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

fn stalled_view() -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(harness(1, EventType::RunCreated, json!({})));
    s.apply(harness(
        2,
        EventType::GoalStatus,
        json!({"status": "stalled", "phase": "delivering"}),
    ));
    s.apply(harness(
        3,
        EventType::DeliveryReady,
        json!({"artifactId": "zip-1", "sha256": "0123456789abcdef0123456789abcdef", "sizeBytes": 3000}),
    ));
    s.view()
}

fn card() -> FinalCard {
    FinalCard {
        local_path: "/downloads/s3-only-R1-abc1234.zip".into(),
        presigned_url: None,
        expires_at: None,
        usage: None,
        tests: None,
        flow: None,
        check: None,
        label_missing_after: None,
        session: None,
        outside_prompts: None,
        failed_output: Vec::new(),
    }
}

#[test]
fn i1286_the_words_of_a_run_whose_session_sent_no_end_record() {
    // The code alone, with no sentence, is the same code.
    assert_eq!(
        phase_listed_for(STALLED, DELIVERING, Some("no_end_record")),
        LISTED
    );
    let listed = phase_listed_for(STALLED, DELIVERING, Some(NO_RECORD));
    assert_eq!(
        listed, LISTED,
        "TRIGGER PRESENT: the run with no end record reads {listed:?}"
    );
    assert_ne!(listed, "delivered");
    assert!(
        listed.contains("ham pull") && listed.contains("--snapshot"),
        "{listed}"
    );
    assert!(listed.contains("zip"), "{listed}");
    assert_eq!(banned_claim_word(&listed), None);
    let shown = phase_shown_for(STALLED, DELIVERING, Some(NO_RECORD)).unwrap();
    assert_eq!(shown, SHOWN);
    assert!(shown.chars().count() <= 12, "{shown}");
    assert_ne!(shown, "delivering");
}

#[test]
fn i1286_other_codes_and_statuses_read_as_before() {
    // The words of issue 1151 stay.
    assert_eq!(
        phase_listed_for(STALLED, DELIVERING, Some(PROVIDER)),
        "provider stopped it; work so far saved"
    );
    assert_eq!(
        phase_shown_for(STALLED, DELIVERING, Some(PROVIDER)),
        Some("by provider")
    );
    for reason in [
        None,
        Some("session_lost: the session stopped answering before it finished"),
        Some("no_progress: several sessions in a row ran to their time limit and changed nothing"),
    ] {
        assert_eq!(phase_listed_for(STALLED, DELIVERING, reason), "delivered");
        assert_eq!(
            phase_shown_for(STALLED, DELIVERING, reason),
            Some("delivering")
        );
    }
    // A `complete` run with the code (none is written) keeps `delivered`; a paused one too.
    for status in [GoalStatus::Complete, GoalStatus::Paused] {
        assert_eq!(
            phase_listed_for(Some(status), DELIVERING, Some(NO_RECORD)),
            "delivered"
        );
    }
    assert_eq!(
        phase_shown_for(Some(GoalStatus::Complete), DELIVERING, Some(NO_RECORD)),
        None
    );
    // Another phase is written as stored.
    assert_eq!(
        phase_listed_for(STALLED, Some(GoalPhase::Green), Some(NO_RECORD)),
        "green"
    );
}

#[test]
fn i1286_the_status_line_and_the_cards_never_say_delivered() {
    let v = stalled_view().with_status_reason(Some(NO_RECORD));
    let line = status_line(&v);
    assert!(line.contains(&format!("stalled ({LISTED})")), "{line}");
    assert!(!line.contains("(delivered)"), "{line}");
    let text = final_card(&v, &card());
    assert_eq!(
        text.lines().next().unwrap(),
        format!("Run       {RUN} stalled ({LISTED})")
    );
    assert!(text.contains("\nZip       "), "the zip stays: {text}");
    let shown = final_card_shown(&v, &card());
    assert_eq!(
        shown.lines().next().unwrap(),
        format!("Run       {RUN} stalled ({SHOWN})")
    );
    assert_eq!(v.phase_now(), Some(SHOWN));
}
