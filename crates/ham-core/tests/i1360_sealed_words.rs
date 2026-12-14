//! Issue 1360: the box's words for a send refused 409 `run-sealed`. The refusal comes while the run is ending and before its work is
//! delivered (a finished run answers `run-finished`), so the words say the work is delivered when the run ends, never that it is now.
#![allow(clippy::unwrap_used)]

use ham_core::messages::{explain_refusal, explain_refusal_for};

#[test]
fn i1360_the_words_of_a_run_sealed_refusal_say_the_work_is_delivered_when_the_run_ends_not_now() {
    let r = explain_refusal(409, "run-sealed", "the server's words");
    assert!(r.definitive && r.restore_text, "{r:?}");
    assert!(r.text.contains("ending"), "{}", r.text);
    assert!(
        !r.text.contains("its work is delivered,") && !r.text.contains("the work is delivered,"),
        "the box says the work is delivered while the run is still ending: {}",
        r.text
    );
    assert!(
        r.text.contains("delivered when the run ends"),
        "the box does not say when the work is delivered: {}",
        r.text
    );
    assert!(r.text.contains("follow-up run"), "{}", r.text);
    assert_eq!(
        explain_refusal_for(Some("opencode"), 409, "run-sealed", "").text,
        r.text
    );
}
