//! Issue 1223: the run card and the export commit's message say in the same words that a
//! flattened export keeps none of the ancestry of the merge commits of the range the export was judged over. The two crates each carry the sentence
//! (run-session does not depend on delivery outside its tests), so this test holds the two copies to each other.
#![allow(clippy::unwrap_used)]

#[test]
fn i1223_the_run_card_and_the_export_message_say_the_merge_warning_in_the_same_words() {
    for n in [1, 2, 7] {
        assert_eq!(
            run_session::finalize::merge_sentence(n),
            delivery::export::merge_sentence(n),
            "{n} merge commits"
        );
    }
    assert!(run_session::finalize::merge_sentence(1).contains("1 merge commit;"));
    assert!(run_session::finalize::merge_sentence(2).contains("2 merge commits;"));
}

/// Review of issue 1223 (follow-up 4): the validator counts the merge commits of the commits the export was judged over (from the base
/// it was judged from, or every commit of the head without one, to the run's head); for a follow-up judged from an earlier run's base
/// those hold that run's merges too. Both copies say what they count instead of "the run's history".
#[test]
fn i1223_the_merge_words_say_they_count_the_judged_range() {
    for words in [
        run_session::finalize::merge_sentence(2),
        delivery::export::merge_sentence(2),
    ] {
        for part in [
            "The commits the export was judged over held 2 merge commits",
            "earlier runs judged with it count too",
        ] {
            assert!(words.contains(part), "{part}: {words}");
        }
        assert!(!words.contains("The run's history held"), "{words}");
    }
}
