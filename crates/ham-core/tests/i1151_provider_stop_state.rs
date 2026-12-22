//! Issue 1151: a run the model provider stopped says so in the text forms of the run list and the run screen, and the run list shows the
//! provider's text. Such a run is `stalled` with the reason code `provider_error`; its zip and pull request stay as the work so far.
#![allow(clippy::unwrap_used)]

use ham_core::render::{
    FinalCard, final_card, final_card_shown, phase_listed_for, phase_shown_for,
    provider_detail_shown, provider_stopped, status_line,
};
use ham_core::run_index::{RunIndexItem, RunRow};
use ham_core::runfilter::RunRow as ListRow;
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::goal::{GoalPhase, GoalStatus};
use serde_json::{Value, json};

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000S7";
const STOPPED: &str = "provider_error: the model provider stopped the run before Cline finished (its content filter blocked a response)";
const TEXT: &str = "engine error -32603: Internal error: Model returned no content because the response was blocked by a content filter. Retrying is unlikely to help - try rephrasing the request.";

fn harness(n: u8, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-04T09:30:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

/// A run whose last stored status is `stalled` with the phase `delivering`, its zip delivered.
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

fn summary(reason: Option<&str>) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test", "resumeMode": "follow_up",
    });
    if let Some(r) = reason {
        v["statusReason"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

const STALLED: Option<GoalStatus> = Some(GoalStatus::Stalled);
const DELIVERING: Option<GoalPhase> = Some(GoalPhase::Delivering);

#[test]
fn i1151_the_words_of_a_run_the_provider_stopped() {
    assert!(provider_stopped(STALLED, Some(STOPPED)));
    assert_eq!(
        phase_listed_for(STALLED, DELIVERING, Some(STOPPED)),
        "provider stopped it; work so far saved"
    );
    assert_eq!(
        phase_shown_for(STALLED, DELIVERING, Some(STOPPED)),
        Some("by provider")
    );
}

#[test]
fn i1151_another_stalled_run_and_a_run_without_a_reason_read_as_before() {
    for reason in [
        None,
        Some("session_lost: the session stopped answering before it finished"),
        Some("silence: Cline sent no output for the silence limit"),
    ] {
        assert!(!provider_stopped(STALLED, reason), "{reason:?}");
        assert_eq!(phase_listed_for(STALLED, DELIVERING, reason), "delivered");
        assert_eq!(
            phase_shown_for(STALLED, DELIVERING, reason),
            Some("delivering")
        );
    }
    assert!(!provider_stopped(Some(GoalStatus::Complete), Some(STOPPED)));
    assert!(!provider_stopped(Some(GoalStatus::Paused), Some(STOPPED)));
}

#[test]
fn i1151_the_status_line_and_the_cards_say_the_provider_stopped_the_run() {
    let v = stalled_view().with_status_reason(Some(STOPPED));
    let line = status_line(&v);
    assert!(
        line.contains("stalled (provider stopped it; work so far saved)"),
        "{line}"
    );
    let card_text = final_card(&v, &card());
    assert_eq!(
        card_text.lines().next().unwrap(),
        format!("Run       {RUN} stalled (provider stopped it; work so far saved)")
    );
    assert!(
        card_text.contains("\nZip       "),
        "the work so far stays: {card_text}"
    );
    let shown = final_card_shown(&v, &card());
    assert_eq!(
        shown.lines().next().unwrap(),
        format!("Run       {RUN} stalled (by provider)")
    );
    assert_eq!(v.phase_now(), Some("by provider"));
}

#[test]
fn i1151_a_view_without_the_reason_reads_as_before() {
    let v = stalled_view();
    assert!(status_line(&v).contains("stalled (delivered)"));
    assert_eq!(v.phase_now(), Some("delivering"));
    let blank = stalled_view().with_status_reason(Some("   "));
    assert_eq!(blank.status_reason, None);
}

#[test]
fn i1151_the_list_row_carries_the_providers_text_from_the_search_item() {
    let item = RunIndexItem {
        run_id: RUN.into(),
        created_at: "2026-12-04T07:20:00Z".into(),
        provider_detail: Some(TEXT.into()),
        ..RunIndexItem::default()
    };
    let row = RunRow::new(summary(Some(STOPPED)), Some(&item));
    assert_eq!(row.provider_detail.as_deref(), Some(TEXT));
    assert_eq!(serde_json::to_value(&row).unwrap()["providerDetail"], TEXT);
    let bare = RunRow::new(summary(Some(STOPPED)), None);
    assert!(
        serde_json::to_value(&bare)
            .unwrap()
            .get("providerDetail")
            .is_none()
    );
}

#[test]
fn i1151_the_runs_screen_row_keeps_the_providers_text_cleaned() {
    let row = ListRow::from_summary(&summary(Some(STOPPED))).with_provider_detail(Some(TEXT));
    assert_eq!(row.provider_detail.as_deref(), Some(TEXT));
    let dirty = format!("{TEXT}\u{1b}[2J");
    let row = ListRow::from_summary(&summary(Some(STOPPED))).with_provider_detail(Some(&dirty));
    assert!(!row.provider_detail.unwrap().contains('\u{1b}'));
    let row = ListRow::from_summary(&summary(Some(STOPPED))).with_provider_detail(None);
    assert_eq!(row.provider_detail, None);
}

/// The worker and the service cut a run's detail with `head_chars` at `MAX_DIRECT_DETAIL_CHARS` and add no mark; the run list cuts a longer
/// text (one a newer stage might send) the same way, so every form shows the same text.
#[test]
fn i1151_a_long_provider_text_is_cut_to_the_detail_limit_without_a_mark() {
    use harness_protocol::direct::head_chars;
    let long = "x".repeat(MAX_DIRECT_DETAIL_CHARS + 1);
    assert_eq!(
        provider_detail_shown(&long),
        "x".repeat(MAX_DIRECT_DETAIL_CHARS)
    );
    // Two bytes a character: the cut counts characters, never bytes.
    let wide = "\u{e9}".repeat(MAX_DIRECT_DETAIL_CHARS + 100);
    let shown = provider_detail_shown(&wide);
    assert_eq!(shown, head_chars(&wide, MAX_DIRECT_DETAIL_CHARS));
    assert_eq!(shown.chars().count(), MAX_DIRECT_DETAIL_CHARS);
    assert!(!shown.contains('\u{2026}'), "{shown}");
    assert_eq!(provider_detail_shown(TEXT), TEXT);
    let whole = "y".repeat(MAX_DIRECT_DETAIL_CHARS);
    assert_eq!(provider_detail_shown(&whole), whole);
}
