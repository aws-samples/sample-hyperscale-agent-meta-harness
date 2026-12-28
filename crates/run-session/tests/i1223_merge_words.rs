//! Issue 1223: the run card and the export commit's message say in the same words
//! (`ham_core::delivery_words::merge_sentence`) that a flattened export keeps none of the ancestry of the merge commits of the range the export
//! was judged over.
#![allow(clippy::unwrap_used)]

use ham_core::delivery_words::merge_sentence;

/// Review of issue 1223 (follow-up 4): the validator counts the merge commits of the commits the export was judged over (from the base
/// it was judged from, or every commit of the head without one, to the run's head); for a follow-up judged from an earlier run's base
/// those hold that run's merges too. The sentence says what it counts instead of "the run's history".
#[test]
fn i1223_the_merge_words_say_they_count_the_judged_range() {
    for (merges, commits, their) in [
        (1, "1 merge commit", "its"),
        (2, "2 merge commits", "their"),
    ] {
        assert_eq!(
            merge_sentence(merges),
            format!(
                "The commits the export was judged over held {commits}; for a follow-up those of earlier runs judged with it count too. The \
                 export keeps none of {their} ancestry, so the merged changes arrive as changes of this one commit."
            )
        );
    }
}
