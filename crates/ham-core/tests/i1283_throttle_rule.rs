//! Issue 1283: the throttle rule of `ham_core::limits`. A provider retry (`turn.progress` of kind `provider-retry`, the payload agentd's collector
//! writes) is a throttle when its class is `transient` and its detail names a throttle; the throttled retries of a run's current session are
//! counted with the model that session is on, from the first one; a new session starts the count again. Stand-in events only.
#![allow(clippy::unwrap_used)]

use ham_core::limits::{is_throttle, throttle_of};
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M9HJ4MXA2C2HD88HD7G2MC0K";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";
const THROTTLE: &str = "engine error -32603: ThrottlingException: Too many requests, please wait";

fn event(n: u32, ty: &str, value: Value) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": format!("01M9HJ4MXA2C2HD88HD7G{n:05}"), "runId": RUN, "agentId": "direct", "seq": n,
        "ts": format!("2026-12-11T05:{:02}:00Z", n % 60), "type": ty, "authority": "agent", "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

fn started(n: u32, session: u32, model: &str) -> Envelope {
    event(
        n,
        "turn.started",
        json!({"turn": 1, "engine": "cline", "model": model, "role": "direct", "session": session}),
    )
}

fn retry(n: u32, attempt: u32, class: &str, detail: &str) -> Envelope {
    event(
        n,
        "turn.progress",
        json!({"turn": 1, "kind": "provider-retry", "attempt": attempt, "of": 4, "class": class, "backoffS": 12, "detail": detail}),
    )
}

#[test]
fn i1283_a_throttle_is_a_transient_retry_whose_detail_names_one() {
    for detail in [
        THROTTLE,
        "Internal error: Throttled",
        "Rate exceeded",
        "too many tokens, please wait before trying again",
        "HTTP 429",
    ] {
        assert!(is_throttle("transient", detail), "{detail}");
    }
    // Another transient failure is no throttle, and a throttle word under another class is not counted either.
    for (class, detail) in [
        ("transient", "Internal error: The operation timed out."),
        ("transient", "Service unavailable"),
        ("permanent", THROTTLE),
        ("unavailable", "ThrottlingException"),
    ] {
        assert!(!is_throttle(class, detail), "{class}: {detail}");
    }
}

#[test]
fn i1283_the_first_throttled_retry_names_the_run_with_its_model_and_the_count() {
    let one = vec![started(1, 1, OPUS), retry(2, 1, "transient", THROTTLE)];
    let t = throttle_of(&one).expect("TRIGGER PRESENT: one throttled retry is the signal");
    assert_eq!(
        (t.model.as_deref(), t.retries, t.session),
        (Some(OPUS), 1, Some(1))
    );
    assert_eq!(t.detail.as_deref(), Some(THROTTLE));
    // Each further throttled retry adds one; a retry of another kind adds none.
    let three = vec![
        started(1, 1, OPUS),
        retry(2, 1, "transient", THROTTLE),
        retry(3, 2, "transient", "The operation timed out."),
        retry(4, 3, "transient", THROTTLE),
    ];
    assert_eq!(throttle_of(&three).unwrap().retries, 2);
}

#[test]
fn i1283_a_session_without_a_throttle_and_a_new_session_name_nothing() {
    assert_eq!(throttle_of(&[started(1, 1, OPUS)]), None);
    assert_eq!(
        throttle_of(&[
            started(1, 1, OPUS),
            retry(2, 1, "transient", "Service unavailable")
        ]),
        None
    );
    // The count is of the current session: a later session starts it again, from its own first throttled retry.
    let later = vec![
        started(1, 1, OPUS),
        retry(2, 1, "transient", THROTTLE),
        event(
            3,
            "turn.progress",
            json!({"turn": 1, "kind": "new-session", "session": 2, "text": "fresh session 2"}),
        ),
    ];
    assert_eq!(throttle_of(&later), None);
    let again = vec![
        started(1, 1, OPUS),
        retry(2, 1, "transient", THROTTLE),
        started(3, 2, OPUS),
        retry(4, 1, "transient", THROTTLE),
    ];
    let t = throttle_of(&again).unwrap();
    assert_eq!((t.retries, t.session), (1, Some(2)));
}

#[test]
fn i1283_the_model_is_the_one_the_session_switched_to_and_the_order_is_the_event_order() {
    let switched = vec![
        retry(4, 1, "transient", THROTTLE),
        started(1, 1, OPUS),
        event(
            3,
            "turn.progress",
            json!({"turn": 1, "kind": "provider-switch", "n": 1, "from": OPUS, "to": SOL, "switchKind": "model", "class": "transient"}),
        ),
    ];
    let t = throttle_of(&switched).unwrap();
    assert_eq!((t.model.as_deref(), t.retries), (Some(SOL), 1));
}

/// Review of issue 1283: the status 429 is a throttle only as a number of its own; a detail that holds the digits inside another number (a time,
/// a request id) is no throttle.
#[test]
fn i1283_429_inside_another_number_is_no_throttle() {
    for detail in [
        "Internal error: The operation timed out after 14290 ms",
        "request 4291a9 failed: Service unavailable",
    ] {
        assert!(!is_throttle("transient", detail), "{detail}");
    }
    for detail in ["HTTP 429", "status 429: slow down", "(429)"] {
        assert!(is_throttle("transient", detail), "{detail}");
    }
}

/// Issue 1283: the throttled retries are counted per model. Retries counted on a model stay with it when the ladder
/// switches to another model in the same session: a switch to a model that was never throttled names nothing, a throttled retry after the
/// switch is counted on the new model from one, and a switch back names the first model with its own count.
#[test]
fn dnew_r48fix_throttled_retries_before_a_switch_stay_with_their_model() {
    let switch = |n: u32, from: &str, to: &str| {
        event(
            n,
            "turn.progress",
            json!({"turn": 1, "kind": "provider-switch", "n": 1, "from": from, "to": to, "switchKind": "model", "class": "transient"}),
        )
    };
    let mut events = vec![
        started(1, 1, OPUS),
        retry(2, 1, "transient", THROTTLE),
        retry(3, 2, "transient", THROTTLE),
        switch(4, OPUS, SOL),
    ];
    assert_eq!(
        throttle_of(&events),
        None,
        "the session moved to a model that was never throttled"
    );
    events.push(retry(5, 1, "transient", THROTTLE));
    let t = throttle_of(&events).expect("a throttled retry on the new model");
    assert_eq!((t.model.as_deref(), t.retries), (Some(SOL), 1));
    events.push(switch(6, SOL, OPUS));
    let t = throttle_of(&events).expect("the first model's own count");
    assert_eq!((t.model.as_deref(), t.retries), (Some(OPUS), 2));
    // A switch that names the model the session is on already changes nothing.
    events.push(switch(7, OPUS, OPUS));
    assert_eq!(throttle_of(&events).map(|t| t.retries), Some(2));
}
