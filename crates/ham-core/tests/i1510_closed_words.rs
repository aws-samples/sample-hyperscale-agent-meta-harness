//! Issue 1510: the app shows the service's own words for a run that was closed to messages after a start that missed the message
//! store, and does not turn them into "the run is ending".

use ham_core::messages::explain_refusal_for;

#[test]
fn i1510_the_words_for_a_run_closed_after_the_start_are_shown_as_the_service_wrote_them() {
    let words = "the run was closed to messages after this session had started, so it takes none now; if the run's next session starts, it takes them again";
    let shown = format!("{:?}", explain_refusal_for(None, 409, "run-sealed", words));
    assert!(shown.contains("was closed to messages after"), "{shown}");
    assert!(!shown.contains("the run is ending"), "{shown}");
}

/// The ledger's own time tells which state the run is in; within one second, or without that time, the words claim neither.
#[test]
fn i1510_each_state_of_a_closed_run_has_its_own_words() {
    use ham_core::session_end::{
        CLOSED_LATER_WORDS, CLOSED_NOW_WORDS, NOT_OPENED_WORDS, closed_words,
    };
    let missed = "2026-12-23T10:00:00Z";
    for (closed_at, words) in [
        (Some("2026-12-23T09:59:59Z"), NOT_OPENED_WORDS),
        (Some("2026-12-23T10:00:01Z"), CLOSED_LATER_WORDS),
        (Some(missed), CLOSED_NOW_WORDS),
        (None, CLOSED_NOW_WORDS),
    ] {
        assert_eq!(closed_words(missed, closed_at), words, "{closed_at:?}");
        let shown = explain_refusal_for(None, 409, "run-sealed", words);
        assert_eq!(shown.text, words);
    }
}
