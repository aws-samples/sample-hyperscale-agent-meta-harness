//! Issue 1466: the one rule of a run the stage holds (`ham_core::held`), the view's hold (`RunView::with_held`) and the status line of a
//! held view. A run started with `--after`, `--start-at`, or queued behind the stage's update is `active` and stored in the phase
//! `planning`; only its summary's `startWhen` and `updateWaitSince` say that it waits. `ham watch` read `active (planning) agents 0` for it;
//! a view that carries the hold reads `active (held)`, names what it waits for and has a `Next:` sentence. A view without a hold keeps the
//! line it had. The run ids are made up.
#![allow(clippy::unwrap_used)]

use ham_core::held::{HELD_PHASE, held_words, is_held, next_step};
use ham_core::render::status_line;
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "R1";
const BEFORE: &str = "01K6A0000000000000000000H8";
const AT: &str = "2027-01-05T09:00:00Z";
const SINCE: &str = "2026-12-05T16:01:00Z";

fn summary(status: &str, extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": status, "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-20T09:00:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn harness(n: u8, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-20T09:00:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

/// The view of a run whose only event is `run.created`, as the stage leaves a held run: `active (planning)`.
fn created() -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(harness(1, EventType::RunCreated, json!({})));
    s.view()
}

/// The view of a run whose events say `status` (and `run.completed` for `with_end`).
fn ended(status: &str, with_end: bool) -> RunView {
    let mut s = RunState::new(RUN);
    s.apply(harness(1, EventType::RunCreated, json!({})));
    s.apply(harness(
        2,
        EventType::GoalStatus,
        json!({"status": status, "phase": "planning"}),
    ));
    if with_end {
        s.apply(harness(
            3,
            EventType::RunCompleted,
            json!({"status": status}),
        ));
    }
    s.view()
}

fn after_run() -> RunSummary {
    summary("active", json!({"startWhen": {"afterRun": BEFORE}}))
}

#[test]
fn i1466_core_held_words() {
    let s = after_run();
    assert!(is_held(&s));
    assert_eq!(HELD_PHASE, "held");
    assert_eq!(
        held_words(&s).as_deref(),
        Some(format!("waits to start when run {BEFORE} delivers").as_str())
    );
    assert_eq!(
        next_step(&s).as_deref(),
        Some(
            format!("Next: it starts by itself when run {BEFORE} delivers; ham watch {BEFORE} follows that run.")
                .as_str()
        )
    );
    let s = summary("active", json!({"startWhen": {"at": AT}}));
    assert_eq!(
        held_words(&s).as_deref(),
        Some(format!("waits to start at {AT}").as_str())
    );
    assert_eq!(
        next_step(&s).as_deref(),
        Some(format!("Next: it starts by itself at {AT}.").as_str())
    );
    let s = summary("active", json!({"updateWaitSince": SINCE}));
    let update = format!("waits for the stage's update (since {SINCE})");
    let update_next = "Next: it starts by itself after the stage's update.";
    assert_eq!(held_words(&s).as_deref(), Some(update.as_str()));
    assert_eq!(next_step(&s).as_deref(), Some(update_next));
    // Both: the update's words win, in the words and in the next step.
    let s = summary(
        "active",
        json!({"updateWaitSince": SINCE, "startWhen": {"afterRun": BEFORE}}),
    );
    assert_eq!(held_words(&s).as_deref(), Some(update.as_str()));
    assert_eq!(next_step(&s).as_deref(), Some(update_next));
    // A run that ended without starting is no hold: the words of `ham runs` say it did not start, and there is no next step.
    for status in ["blocked", "cleared"] {
        let s = summary(status, json!({"startWhen": {"afterRun": BEFORE}}));
        assert!(!is_held(&s), "{status}");
        assert_eq!(
            held_words(&s).as_deref(),
            Some(format!("did not start (waited for run {BEFORE})").as_str())
        );
        assert_eq!(next_step(&s), None, "{status}");
    }
    // A started run has none of them.
    let s = summary("active", json!({}));
    assert!(!is_held(&s));
    assert_eq!(held_words(&s), None);
    assert_eq!(next_step(&s), None);
}

#[test]
fn i1466_core_words_clean_an_escape_sequence() {
    let dirty_run = format!("{BEFORE}\u{1b}]0;title\u{7}\u{1b}[2J");
    let dirty_at = format!("{AT}\u{1b}[31m");
    for s in [
        summary("active", json!({"startWhen": {"afterRun": dirty_run}})),
        summary("active", json!({"startWhen": {"at": dirty_at}})),
        summary(
            "active",
            json!({"updateWaitSince": format!("{SINCE}\u{1b}[2J")}),
        ),
    ] {
        let words = held_words(&s).unwrap();
        let next = next_step(&s).unwrap();
        let line = status_line(&created().with_held(&s));
        for text in [&words, &next, &line] {
            assert!(!text.contains('\u{1b}'), "{text:?}");
            assert!(!text.contains('\u{7}'), "{text:?}");
            assert_eq!(
                text.as_str(),
                ham_core::sanitize::sanitize_line(text),
                "{text:?}"
            );
        }
        let held = created().with_held(&s).held.unwrap();
        assert_eq!(held.words, words);
        assert_eq!(held.next, next);
    }
    let held = created()
        .with_held(&summary(
            "active",
            json!({"startWhen": {"afterRun": dirty_run}}),
        ))
        .held
        .unwrap();
    assert_eq!(
        held.start_when.unwrap().after_run.as_deref(),
        Some(BEFORE),
        "the raw member is cleaned too"
    );
}

#[test]
fn i1466_core_with_held_and_the_status_line() {
    let plain = created();
    // A view without a hold: the line of the base, byte for byte.
    assert_eq!(status_line(&plain), "run R1 active (planning) agents 0");
    assert_eq!(plain.held, None);
    let v = plain.clone().with_held(&after_run());
    let held = v.held.clone().unwrap();
    assert_eq!(
        held.words,
        format!("waits to start when run {BEFORE} delivers")
    );
    assert_eq!(
        held.next,
        format!(
            "Next: it starts by itself when run {BEFORE} delivers; ham watch {BEFORE} follows that run."
        )
    );
    assert_eq!(
        held.start_when.as_ref().unwrap().after_run.as_deref(),
        Some(BEFORE)
    );
    assert_eq!(held.update_wait_since, None);
    assert_eq!(
        status_line(&v),
        format!("run R1 active (held) agents 0 \u{b7} waits to start when run {BEFORE} delivers")
    );
    // The stored phase and status are not changed: only the line reads `held`.
    assert_eq!(v.phase, plain.phase);
    assert_eq!(v.status, plain.status);
    // Both members are kept raw, the words are the update's.
    let both = plain.clone().with_held(&summary(
        "active",
        json!({"updateWaitSince": SINCE, "startWhen": {"at": AT}}),
    ));
    let held = both.held.clone().unwrap();
    assert_eq!(held.update_wait_since.as_deref(), Some(SINCE));
    assert_eq!(held.start_when.as_ref().unwrap().at.as_deref(), Some(AT));
    assert_eq!(
        status_line(&both),
        format!(
            "run R1 active (held) agents 0 \u{b7} waits for the stage's update (since {SINCE})"
        )
    );
    // A later summary without the condition takes the hold off.
    let released = v.with_held(&summary("active", json!({})));
    assert_eq!(released.held, None);
    assert_eq!(status_line(&released), "run R1 active (planning) agents 0");
}

#[test]
fn i1466_core_a_view_with_no_status_yet_reads_active_while_held() {
    let none = RunState::new(RUN).view();
    assert_eq!(none.status, None);
    let v = none.clone().with_held(&after_run());
    assert!(v.held.is_some());
    assert_eq!(
        status_line(&v),
        format!("run R1 active (held) agents 0 \u{b7} waits to start when run {BEFORE} delivers")
    );
    assert_eq!(
        status_line(&none),
        status_line(&none.clone().with_held(&summary("active", json!({}))))
    );
}

#[test]
fn i1466_core_ended_runs_show_no_hold() {
    // An empty condition without `updateWaitSince` shows nothing.
    let empty = created().with_held(&summary("active", json!({"startWhen": {}})));
    assert_eq!(empty.held, None);
    assert_eq!(status_line(&empty), "run R1 active (planning) agents 0");
    // A summary of a run that ended without starting.
    for status in ["blocked", "cleared"] {
        let v = created().with_held(&summary(status, json!({"startWhen": {"afterRun": BEFORE}})));
        assert_eq!(v.held, None, "{status}");
    }
    // A view whose events say the run ended never shows a hold, also from a stale earlier read that still said held.
    for (status, with_end) in [
        ("blocked", false),
        ("blocked", true),
        ("cleared", false),
        ("complete", true),
        ("stalled", true),
    ] {
        let view = ended(status, with_end);
        let before = status_line(&view);
        let v = view.with_held(&after_run());
        assert_eq!(v.held, None, "{status}");
        assert_eq!(status_line(&v), before, "{status}");
        assert!(!status_line(&v).contains("held"), "{status}");
    }
}
