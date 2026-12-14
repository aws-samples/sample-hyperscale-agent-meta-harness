//! Issue 1360: the words of the plain `run-sealed` refusal, the one `ham say` prints. control-api answers `run-finished` once the run has
//! finished, before the ledger is asked, so this refusal always comes while the run is still ending (its review round, its last seal, its
//! end sequence) and its work is not delivered yet: the words say it is delivered when the run ends, never that it is delivered now.
#![allow(clippy::unwrap_used)]

use harness_protocol::messages::RejectReason;
use message_ledger::Refusal;

#[test]
fn i1360_the_run_sealed_refusal_says_the_work_is_delivered_when_the_run_ends_not_now() {
    let words = Refusal::RunSealed(None).message();
    assert!(words.contains("ending"), "{words}");
    assert!(
        !words.contains("the work is delivered,") && !words.contains("its work is delivered,"),
        "the refusal says the work is delivered while the run is still ending: {words}"
    );
    assert!(
        words.contains("delivered when the run ends"),
        "the refusal does not say when the work is delivered: {words}"
    );
    assert!(words.contains("follow-up run"), "{words}");
    // The engine's name changes nothing of these words, and a seal that names its reason as run-sealed reads the same.
    assert_eq!(Refusal::RunSealed(None).message_for("OpenCode"), words);
    assert_eq!(
        Refusal::RunSealed(Some(RejectReason::RunSealed)).message(),
        words
    );
}
