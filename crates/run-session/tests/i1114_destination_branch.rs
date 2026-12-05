//! Issue 1114: the words of the pull request name the branch the gateway targets for a pull request that is no follow-up.
#![allow(clippy::unwrap_used)]

use run_session::text::PR_DESTINATION_BRANCH;

#[test]
fn i1114_the_branch_the_words_name_is_the_one_the_gateway_targets() {
    assert_eq!(PR_DESTINATION_BRANCH, delivery::checks::DESTINATION_BRANCH);
}
