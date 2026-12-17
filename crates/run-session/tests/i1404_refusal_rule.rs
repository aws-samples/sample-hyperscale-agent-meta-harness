//! Issue 1404: the pure rule that tells a start the invocation check refused from a lost session (`start_session::invocation_refusal`). The
//! runs through the machine and the ops are in `i1404_invocation_refusal.rs`; this file names the rule's own symbols, which the release
//! before issue 1404 did not have, so it is kept apart from the tests that ran red on that release.
#![allow(clippy::unwrap_used)]

use run_session::start_session::{INVOCATION_REFUSAL_PREFIX, invocation_refusal};

const MODEL_ID_REFUSAL: &str = "invocation: model.id must be [A-Za-z0-9._:-]+";

/// The rule answers a refused start only for the error name and the words of the invocation check, on the first slice, while that slice's
/// Turn item was never invoked. A later slice, an invoked session, another error name, no error name and other words keep the path of a lost
/// session.
#[test]
fn i1404_only_a_first_start_the_invocation_check_refused_is_a_refused_start() {
    assert_eq!(INVOCATION_REFUSAL_PREFIX, "invocation: ");
    let invalid = Some("RunSessionInvalid");
    assert!(invocation_refusal(invalid, MODEL_ID_REFUSAL, 1, false));
    assert!(!invocation_refusal(invalid, MODEL_ID_REFUSAL, 2, false));
    assert!(!invocation_refusal(invalid, MODEL_ID_REFUSAL, 1, true));
    assert!(!invocation_refusal(
        Some("RunSessionUnavailable"),
        MODEL_ID_REFUSAL,
        1,
        false
    ));
    assert!(!invocation_refusal(None, MODEL_ID_REFUSAL, 1, false));
    assert!(!invocation_refusal(
        invalid,
        "no worker runtime is deployed",
        1,
        false
    ));
}
